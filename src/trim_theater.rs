#[derive(Clone, Copy)]
enum TheaterIcon {
    Bullet,
    Skull,
    StarFill,
    Scissors,
    Volume2,
    VolumeX,
    AudioWaveform,
    BookmarkPlus,
    Trash,
    Upload,
    Film,
    Sparkles,
}

fn theater_icon(icon: TheaterIcon) -> Icon {
    const SVG_BULLET: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19.5 4.5c-2.5-.5-5 .4-7 2.4L5 14.4l4.6 4.6 7.5-7.5c2-2 2.9-4.5 2.4-7Z"/><path d="m11.2 8.2 4.6 4.6"/><path d="m3.8 15.6 4.6 4.6"/></svg>"#;
    const SVG_SKULL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m12.5 17-.5-1-.5 1h1z"/><path d="M15 22a1 1 0 0 0 1-1v-1a2 2 0 0 0 1.56-3.25 8 8 0 1 0-11.12 0A2 2 0 0 0 8 20v1a1 1 0 0 0 1 1z"/><circle cx="15" cy="12" r="1"/><circle cx="9" cy="12" r="1"/></svg>"#;
    const SVG_SCISSORS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="6" cy="6" r="3"/><path d="M8.12 8.12 12 12"/><path d="M20 4 8.12 15.88"/><circle cx="6" cy="18" r="3"/><path d="M14.8 14.8 20 20"/></svg>"#;
    const SVG_VOLUME2: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><path d="M16 9a5 5 0 0 1 0 6"/><path d="M19.364 18.364a9 9 0 0 0 0-12.728"/></svg>"#;
    const SVG_VOLUMEX: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4.702a.7.7 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.7.7 0 0 0 11 19.298z"/><path d="m16.5 14.5 5-5"/><path d="m16.5 9.5 5 5"/></svg>"#;
    const SVG_WAVEFORM: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 13a2 2 0 0 0 2-2V7a2 2 0 0 1 4 0v13a2 2 0 0 0 4 0V4a2 2 0 0 1 4 0v13a2 2 0 0 0 4 0v-4a2 2 0 0 1 2-2"/></svg>"#;
    const SVG_BOOKMARK_PLUS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 7v6"/><path d="M15 10H9"/><path d="M17 3a2 2 0 0 1 2 2v15a1 1 0 0 1-1.496.868l-4.512-2.578a2 2 0 0 0-1.984 0l-4.512 2.578A1 1 0 0 1 5 20V5a2 2 0 0 1 2-2z"/></svg>"#;
    const SVG_TRASH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 11v6"/><path d="M14 11v6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/></svg>"#;
    const SVG_UPLOAD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v12"/><path d="m17 8-5-5-5 5"/><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/></svg>"#;
    const SVG_FILM: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M7 3v18"/><path d="M3 7.5h4"/><path d="M3 12h18"/><path d="M3 16.5h4"/><path d="M17 3v18"/><path d="M17 7.5h4"/><path d="M17 16.5h4"/></svg>"#;
    const SVG_SPARKLES: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z"/><path d="M20 2v4"/><path d="M22 4h-4"/><circle cx="4" cy="20" r="2"/></svg>"#;

    match icon {
        TheaterIcon::Bullet => Icon::empty().data(SVG_BULLET),
        TheaterIcon::Skull => Icon::empty().data(SVG_SKULL),
        TheaterIcon::StarFill => Icon::new(IconName::StarFill),
        TheaterIcon::Scissors => Icon::empty().data(SVG_SCISSORS),
        TheaterIcon::Volume2 => Icon::empty().data(SVG_VOLUME2),
        TheaterIcon::VolumeX => Icon::empty().data(SVG_VOLUMEX),
        TheaterIcon::AudioWaveform => Icon::empty().data(SVG_WAVEFORM),
        TheaterIcon::BookmarkPlus => Icon::empty().data(SVG_BOOKMARK_PLUS),
        TheaterIcon::Trash => Icon::empty().data(SVG_TRASH),
        TheaterIcon::Upload => Icon::empty().data(SVG_UPLOAD),
        TheaterIcon::Film => Icon::empty().data(SVG_FILM),
        TheaterIcon::Sparkles => Icon::empty().data(SVG_SPARKLES),
    }
}

#[derive(Clone)]
struct MarkerCluster {
    members:Vec<usize>,
    frac: f32,
    primary_sec: f64,
    kind: String,
    count: usize,
    label: String,
}

fn mark_kind_priority(kind: &str) -> u8 {
    match kind {
        "kill" => 3,
        "manual" => 2,
        _ => 1,
    }
}

fn cluster_highlight_marks(
    marks: &[HighlightMark],
    view_s: f64,
    view_e: f64,
) -> Vec<MarkerCluster> {
    let view_span = (view_e - view_s).max(0.5);
    let mut visible: Vec<(usize,&HighlightMark)> = marks
        .iter().enumerate()
        .filter(|(_,m)| m.video_sec >= view_s && m.video_sec <= view_e)
        .collect();
    visible.sort_by(|(_,a), (_,b)| {
        a.video_sec
            .partial_cmp(&b.video_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let merge_gap = view_span * 0.024;
    let mut clusters: Vec<MarkerCluster> = Vec::new();
    for (idx,m) in visible {
        if let Some(last) = clusters.last_mut() {
            if (m.video_sec - last.primary_sec).abs() <= merge_gap {
                last.count += 1;last.members.push(idx);
                if mark_kind_priority(&m.kind) > mark_kind_priority(&last.kind) {
                    last.kind = m.kind.clone();
                    last.label = m.label.clone();
                }
                continue;
            }
        }
        let frac = ((m.video_sec - view_s) / view_span).clamp(0.015, 0.985) as f32;
        clusters.push(MarkerCluster {
            members:vec![idx],
            frac,
            primary_sec: m.video_sec,
            kind: m.kind.clone(),
            count: 1,
            label: m.label.clone(),
        });
    }
    clusters
}

fn format_theater_title(clip: &RecordingItem) -> String {
    let game = if clip.game_name.trim().is_empty() {
        "VIGIL".to_string()
    } else {
        clip.game_name.trim().to_ascii_uppercase()
    };
    let date_part = format_unix_short(clip.modified_unix);
    if clip.is_clip {
        if let Some(ref rng) = clip.clip_range_label {
            format!("HIGHLIGHT · {game} · {rng}")
        } else {
            format!("HIGHLIGHT · {game} · {date_part}")
        }
    } else {
        format!("{game} · {date_part}")
    }
}

fn format_playlist_title(item: &RecordingItem) -> String {
    let game = if item.game_name.trim().is_empty() {
        "Recording".to_string()
    } else {
        item.game_name.trim().to_string()
    };
    if item.is_clip {
        if let Some(ref rng) = item.clip_range_label {
            format!("高光 · {game} ({rng})")
        } else {
            format!("高光 · {game}")
        }
    } else {
        format!("{game} · {}", item.codec)
    }
}

impl ClipLiteApp {
    /// Insights Capture inspired full-bleed Cinema Theater:
    /// Left: Seamless Header + Unobstructed 16:9 Video Stage + Floating Unified Player/NLE Dock
    /// Right: Full-Height Related Recordings & Match Highlights Rail
    fn render_trim_share_panel(
        &self,
        clip: &RecordingItem,
        _viewport: Size<Pixels>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dur = self.selected_duration.max(0.5);
        let clip_path = clip.path.clone();
        let clip_path_reveal = clip.path.clone();
        let clip_path_share = clip.path.clone();
        let clip_path_del = clip.path.clone();
        let clip_play = clip.path.clone();
        let clip_fname = clip.filename.clone();
        let clip_is_fav = clip.is_favorite;
        let last_trim = self.last_trimmed_path.clone();
        let last_trim_share = self.last_trimmed_path.clone();

        let cur_start = self
            .input_trim_start
            .read(cx)
            .value()
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0);
        let cur_end = self
            .input_trim_end
            .read(cx)
            .value()
            .trim()
            .parse::<f64>()
            .unwrap_or(dur);
        let sel_len = (cur_end - cur_start).max(0.0);
        let playhead = self.playhead_sec;

        let view_s = self.timeline_view_start.clamp(0.0, dur);
        let view_e = self.timeline_view_end.clamp((view_s + 0.5).min(dur), dur);
        let view_span = (view_e - view_s).max(0.5);
        let zoom_x = (dur / view_span).max(1.0);
        let is_zoomed = zoom_x > 1.05;

        let kills_count = self.clip_marks.iter().filter(|m| m.kind == "kill").count();
        let manual_count = self
            .clip_marks
            .iter()
            .filter(|m| m.kind == "manual")
            .count();
        let has_highlights = kills_count > 0 || manual_count > 0;
        let total_hl = kills_count + manual_count;
        let clusters = cluster_highlight_marks(&self.clip_marks, view_s, view_e);

        let muted = self.preview_muted || self.preview_volume <= 0.005;
        let is_uploading_this =
            self.uploading && self.uploading_path.as_deref() == Some(clip.path.as_str());
        let cloud_ready = self.cloud_backend_ready();

        // Deep obsidian cinema palette in dark mode; clean theme-integrated surfaces in light mode.
        let theater_bg = if p.is_dark { rgb(0x06070b) } else { p.app_bg };
        let stage_bg = rgb(0x000000);
        let divider_col = if p.is_dark {
            rgb(0x181b26)
        } else {
            p.border_subtle
        };
        let dock_bg = if p.is_dark {
            rgb(0x10121b)
        } else {
            p.card_bg
        };
        let dock_border = if p.is_dark {
            rgb(0x1f2333)
        } else {
            p.border
        };
        let pill_bg = if p.is_dark {
            rgb(0x191d2b)
        } else {
            p.surface_subtle
        };
        let pill_hover = if p.is_dark {
            rgb(0x23293d)
        } else {
            p.row_hover
        };
        let pill_border = if p.is_dark {
            rgb(0x272d42)
        } else {
            p.border
        };
        let row_hover = if p.is_dark {
            rgb(0x121520)
        } else {
            p.row_hover
        };
        let row_active = if p.is_dark {
            rgb(0x161a29)
        } else {
            p.surface_subtle
        };
        let icon_hover = if p.is_dark {
            rgb(0x181c2a)
        } else {
            p.row_hover
        };
        let accent_hsla = Hsla::from(p.accent);
        let show_nle_studio =
            self.theater_trim_open || self.theater_audio_open || !self.stitch_segments.is_empty();

        // Build related playlist: child clips of this recording pinned at top, then recent recordings
        let mut playlist: Vec<&RecordingItem> = Vec::with_capacity(self.recordings.len());
        let mut child_clips: Vec<&RecordingItem> = Vec::new();
        let mut others: Vec<&RecordingItem> = Vec::new();
        for rec in &self.recordings {
            let is_child_of_current = rec.is_clip
                && rec
                    .parent_filename
                    .as_deref()
                    .is_some_and(|pf| pf.eq_ignore_ascii_case(&clip.filename));
            if is_child_of_current {
                child_clips.push(rec);
            } else {
                others.push(rec);
            }
        }
        playlist.extend(child_clips);
        playlist.extend(others);

        let display_title = format_theater_title(clip);

        div()
            .flex_1()
            .min_h_0()
            .h_full()
            .w_full()
            .bg(theater_bg)
            .flex()
            .flex_row()
            .overflow_hidden()
            // =====================================================================
            // LEFT COLUMN: Full-Height Cinema Theater (Header + Stage + Unified Dock)
            // =====================================================================
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    // 1. Minimal Seamless Top Header (no card frame, pure cinema breathing room)
                    .child(
                        div()
                            .w_full()
                            .h(px(54.))
                            .flex_shrink_0()
                            .px_6()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            // Left: Back circle + Clean Match Title + Subtle Icon Actions
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .id("trim-back-btn")
                                            .cursor_pointer()
                                            .size(px(30.))
                                            .rounded_full()
                                            .bg(pill_bg)
                                            .border_1()
                                            .border_color(pill_border)
                                            .hover(move |s| s.bg(pill_hover))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(p.text_primary)
                                            .child(Icon::new(IconName::ArrowLeft).size(px(14.)))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.preview_gen =
                                                    this.preview_gen.wrapping_add(1);
                                                this.waveform_cancel.store(
                                                    true,
                                                    std::sync::atomic::Ordering::Release,
                                                );
                                                this.preview_playing = false;
                                                this.preview_dragging = false;
                                                this.theater_trim_open = false;
                                                this.theater_audio_open = false;
                                                this.theater_confirm_delete = false;
                                                this.preview_player = None;
                                                this.selected_clip = None;
                                                if let Some(old) = this.preview_image.take() {
                                                    let _ = window.drop_image(old);
                                                }
                                                this.clip_marks.clear();
                                                this.marks_loading = false;
                                                this.clip_waveform = Arc::new(Vec::new());
                                                this.waveform_loading = false;
                                                this.stitch_segments.clear();
                                                this.last_trimmed_path = None;
                                                this.last_share_url = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(14.5))
                                            .font_bold()
                                            .text_color(p.text_primary)
                                            .truncate()
                                            .child(display_title),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(11.5))
                                            .text_color(p.text_muted)
                                            .child(format!(
                                                "{} · {}",
                                                clip.codec,
                                                storage::format_bytes(clip.size_bytes)
                                            )),
                                    )
                                    // Quiet icon-only actions right beside title (Star / Copy / External / Delete)
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .ml_1()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .id("theater-fav-btn")
                                                    .cursor_pointer()
                                                    .size(px(28.))
                                                    .rounded(px(7.))
                                                    .hover(move |s| s.bg(icon_hover))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_color(if clip_is_fav {
                                                        p.amber
                                                    } else {
                                                        p.text_muted
                                                    })
                                                    .child(
                                                        Icon::new(if clip_is_fav {
                                                            IconName::StarFill
                                                        } else {
                                                            IconName::Star
                                                        })
                                                        .size(px(14.)),
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.toggle_clip_favorite(&clip_fname, cx);
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .id("trim-share-orig")
                                                    .cursor_pointer()
                                                    .size(px(28.))
                                                    .rounded(px(7.))
                                                    .hover(move |s| s.bg(icon_hover))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_color(p.text_muted)
                                                    .child(Icon::new(IconName::Copy).size(px(13.5)))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.share_file(&clip_path, cx);
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .id("trim-preview")
                                                    .cursor_pointer()
                                                    .size(px(28.))
                                                    .rounded(px(7.))
                                                    .hover(move |s| s.bg(icon_hover))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_color(p.text_muted)
                                                    .child(
                                                        Icon::new(IconName::ExternalLink)
                                                            .size(px(13.5)),
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if let Err(e) =
                                                            storage::open_with_default_player(
                                                                &clip_play,
                                                            )
                                                        {
                                                            this.show_toast(e, true, cx);
                                                        }
                                                    })),
                                            )
                                            .child(if self.theater_confirm_delete {
                                                div()
                                                    .id("theater-del-confirm")
                                                    .cursor_pointer()
                                                    .h(px(26.))
                                                    .px_2()
                                                    .rounded(px(6.))
                                                    .bg(p.danger)
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .text_size(px(11.))
                                                    .font_semibold()
                                                    .text_color(rgb(0xffffff))
                                                    .child(theater_icon(TheaterIcon::Trash).size(px(11.)))
                                                    .child("确认删除")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.preview_gen =
                                                                this.preview_gen.wrapping_add(1);
                                                            this.waveform_cancel.store(
                                                                true,
                                                                std::sync::atomic::Ordering::Release,
                                                            );
                                                            this.preview_playing = false;
                                                            this.preview_dragging = false;
                                                            this.theater_confirm_delete = false;
                                                            this.preview_player = None;
                                                            this.selected_clip = None;
                                                            if let Some(old) =
                                                                this.preview_image.take()
                                                            {
                                                                let _ = window.drop_image(old);
                                                            }
                                                            this.clip_marks.clear();
                                                            this.clip_waveform =
                                                                Arc::new(Vec::new());
                                                            this.stitch_segments.clear();
                                                            let del_p = clip_path_del.clone();
                                                            let eng = this.engine.clone();
                                                            cx.notify();
                                                            cx.spawn(async move |this, cx| {
                                                                let (res, recs, snap) = cx
                                                                    .background_executor()
                                                                    .spawn(async move {
                                                                        let res =
                                                                            storage::delete_recording(
                                                                                &del_p,
                                                                            );
                                                                        eng.refresh_recordings();
                                                                        let recs = eng.recordings();
                                                                        let snap = eng.try_snapshot();
                                                                        (res, recs, snap)
                                                                    })
                                                                    .await;
                                                                let _ = this.update(cx, |this, cx| {
                                                                    this.recordings = recs;
                                                                    if let Some(s) = snap {
                                                                        this.snap = s;
                                                                    }
                                                                    match res {
                                                                        Ok(()) => this.show_toast(
                                                                            "已删除录像文件",
                                                                            false,
                                                                            cx,
                                                                        ),
                                                                        Err(e) => this.show_toast(
                                                                            format!("删除失败：{e}"),
                                                                            true,
                                                                            cx,
                                                                        ),
                                                                    }
                                                                });
                                                            })
                                                            .detach();
                                                        },
                                                    ))
                                                    .into_any_element()
                                            } else {
                                                div()
                                                    .id("theater-del-btn")
                                                    .cursor_pointer()
                                                    .size(px(28.))
                                                    .rounded(px(7.))
                                                    .hover(move |s| {
                                                        s.bg(icon_hover).text_color(p.danger)
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_color(p.text_muted)
                                                    .child(
                                                        theater_icon(TheaterIcon::Trash).size(px(13.5)),
                                                    )
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.theater_confirm_delete = true;
                                                        cx.notify();
                                                    }))
                                                    .into_any_element()
                                            }),
                                    ),
                            )
                            // Right: Optional quick link/output pills + Quiet Folder Icon + Primary Accent Share CTA
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when_some(last_trim, |el, tp| {
                                        el.child(
                                            div()
                                                .id("trim-play-out")
                                                .cursor_pointer()
                                                .h(px(30.))
                                                .px_2p5()
                                                .rounded(px(8.))
                                                .bg(pill_bg)
                                                .border_1()
                                                .border_color(pill_border)
                                                .hover(move |s| s.bg(pill_hover))
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(p.text_primary)
                                                .child(Icon::new(IconName::Play).size(px(11.)))
                                                .child("播成品")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Err(e) =
                                                        storage::open_with_default_player(&tp)
                                                    {
                                                        this.show_toast(e, true, cx);
                                                    }
                                                })),
                                        )
                                    })
                                    .when_some(self.last_share_url.clone(), |el, url| {
                                        el.child(
                                            div()
                                                .id("trim-open-url")
                                                .cursor_pointer()
                                                .h(px(30.))
                                                .px_2p5()
                                                .rounded(px(8.))
                                                .bg(p.accent_soft)
                                                .border_1()
                                                .border_color(p.accent)
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(p.purple)
                                                .child(
                                                    Icon::new(IconName::ExternalLink).size(px(11.)),
                                                )
                                                .child("打开分享页")
                                                .on_click(cx.listener(move |_, _, _, _| {
                                                    let _ = storage::open_with_default_player(&url);
                                                })),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("theater-open-folder")
                                            .cursor_pointer()
                                            .size(px(32.))
                                            .rounded(px(8.))
                                            .hover(move |s| s.bg(icon_hover))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(p.text_secondary)
                                            .child(Icon::new(IconName::Folder).size(px(16.)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Err(e) =
                                                    storage::reveal_in_explorer(&clip_path_reveal)
                                                {
                                                    this.show_toast(e, true, cx);
                                                }
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("theater-share-cta")
                                            .cursor_pointer()
                                            .h(px(34.))
                                            .px_4()
                                            .rounded(px(8.))
                                            .bg(p.accent)
                                            .hover(|s| s.opacity(0.90))
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .text_xs()
                                            .font_bold()
                                            .text_color(rgb(0xffffff))
                                            .child(if self.uploading {
                                                Spinner::new()
                                                    .icon(IconName::LoaderCircle)
                                                    .with_size(px(13.))
                                                    .color(Hsla::from(rgb(0xffffff)))
                                                    .into_any_element()
                                            } else {
                                                theater_icon(TheaterIcon::Upload)
                                                    .size(px(13.5))
                                                    .into_any_element()
                                            })
                                            .child(if self.uploading {
                                                "上传中..."
                                            } else if last_trim_share.is_some() {
                                                "分享成品"
                                            } else {
                                                "分享"
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let target_path = last_trim_share
                                                    .clone()
                                                    .unwrap_or_else(|| clip_path_share.clone());
                                                if cloud_ready {
                                                    this.upload_clip_link(target_path, window, cx);
                                                } else {
                                                    this.share_file(&target_path, cx);
                                                }
                                            })),
                                    ),
                            ),
                    )
                    // 2. Massive Unobstructed 16:9 Cinema Stage (zero borders, zero HUD stickers)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .px_6()
                            .pb_3()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .id("preview-canvas")
                                    .relative()
                                    .cursor_pointer()
                                    .w_full()
                                    .h_full()
                                    .bg(stage_bg)
                                    .rounded(px(6.))
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.theater_confirm_delete = false;
                                        window.focus(&this.app_focus, cx);
                                        this.toggle_preview_play(window, cx);
                                    }))
                                    .child(if let Some(ref frame_img) = self.preview_image {
                                        img(frame_img.clone())
                                            .w_full()
                                            .h_full()
                                            .object_fit(ObjectFit::Contain)
                                            .into_any_element()
                                    } else {
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .text_xs()
                                            .text_color(rgb(0x8c95ad))
                                            .child(
                                                Spinner::new()
                                                    .icon(IconName::LoaderCircle)
                                                    .with_size(px(14.))
                                                    .color(Hsla::from(p.accent)),
                                            )
                                            .child("正在硬件解码视频画面...")
                                            .into_any_element()
                                    })
                                    .when(is_uploading_this, |el| {
                                        el.child(self.render_upload_overlay(p))
                                    }),
                            ),
                    )
                    // 3. Sleek Floating Unified Bottom Player & Expandable NLE Dock
                    .child(
                        div()
                            .id("zoomable-timeline-area")
                            .flex_shrink_0()
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                                let dy = f32::from(ev.delta.pixel_delta(px(20.)).y);
                                if dy.abs() < 0.1 {
                                    return;
                                }
                                let factor = if dy > 0.0 { 0.72 } else { 1.38 };
                                let anchor = this.playhead_sec;
                                this.zoom_timeline_by(factor, anchor, window, cx);
                                cx.stop_propagation();
                            }))
                            .mx_6()
                            .mb_4()
                            .rounded(px(12.))
                            .bg(dock_bg)
                            .border_1()
                            .border_color(dock_border)
                            .flex()
                            .flex_col()
                            .child(self.mark_controls(cx))
                            // A. Insights Capture Signature Highlight Marker Lane right above scrub bar
                            .when(!clusters.is_empty(), |dock| {
                                dock.child(self.render_marker_lane(
                                    "dock-mk",
                                    &clusters,
                                    dur,
                                    p,
                                    cx,
                                ))
                            })
                            // B. Clean Edge-to-Edge Progress Scrub Bar
                            .child(
                                div()
                                    .w_full()
                                    .px_4()
                                    .when(clusters.is_empty(), |el| el.pt_3())
                                    .pb_1()
                                    .child(
                                        Slider::new(&self.slider_timeline)
                                            .horizontal()
                                            .w_full()
                                            .bg(p.accent),
                                    ),
                            )
                            // C. Expandable Inline Waveform & Trim Studio (only when toggled open or stitch queued)
                            .when(show_nle_studio, |dock| {
                                dock.child(
                                    div()
                                        .w_full()
                                        .px_4()
                                        .pt_1p5()
                                        .pb_2()
                                        .border_t_1()
                                        .border_color(divider_col)
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        // Symmetric Violet Audio Waveform Canvas
                                        .when(
                                            self.theater_audio_open || self.theater_trim_open,
                                            |studio| {
                                                studio.child(self.render_waveform_strip(
                                                    dur,
                                                    view_s,
                                                    view_e,
                                                    view_span,
                                                    playhead,
                                                    cur_start,
                                                    cur_end,
                                                    accent_hsla,
                                                    p,
                                                    cx,
                                                ))
                                            },
                                        )
                                        // Dual-Handle Trim Range (full-width aligned with top scrub bar & waveform) + Exact Inputs + Export CTA
                                        .when(self.theater_trim_open, |studio| {
                                            studio
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_0p5()
                                                        .child(
                                                            Slider::new(&self.slider_trim_range)
                                                                .horizontal()
                                                                .w_full()
                                                                .bg(p.accent),
                                                        )
                                                        .child(
                                                            div()
                                                                .w_full()
                                                                .flex()
                                                                .items_center()
                                                                .justify_between()
                                                                .text_size(px(10.5))
                                                                .child(
                                                                    div()
                                                                        .font_semibold()
                                                                        .text_color(p.purple)
                                                                        .child(format!(
                                                                            "起点 {}",
                                                                            format_timecode(cur_start)
                                                                        )),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_color(p.text_muted)
                                                                        .child(format!(
                                                                            "选区 {:.1}s",
                                                                            sel_len
                                                                        )),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .font_semibold()
                                                                        .text_color(p.purple)
                                                                        .child(format!(
                                                                            "终点 {}",
                                                                            format_timecode(cur_end)
                                                                        )),
                                                                ),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .flex()
                                                        .flex_wrap()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap_2()
                                                        // Left: Quick In/Out, Preview Range, Presets, Exact Inputs, Stitch Add
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .flex_wrap()
                                                                .items_center()
                                                                .gap_1p5()
                                                                .child(
                                                                    Button::new("mark-in")
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .label("[ 设起点")
                                                                        .on_click(cx.listener(
                                                                            move |this,
                                                                                  _,
                                                                                  window,
                                                                                  cx| {
                                                                                let end_v = this
                                                                                    .input_trim_end
                                                                                    .read(cx)
                                                                                    .value()
                                                                                    .trim()
                                                                                    .parse::<f64>()
                                                                                    .unwrap_or(dur);
                                                                                let new_s =
                                                                                    this.playhead_sec;
                                                                                let new_e = if end_v
                                                                                    <= new_s + 0.5
                                                                                {
                                                                                    dur
                                                                                } else {
                                                                                    end_v
                                                                                };
                                                                                this.set_trim_range(
                                                                                    new_s, new_e,
                                                                                    window, cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                )
                                                                .child(
                                                                    Button::new("mark-out")
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .label("设终点 ]")
                                                                        .on_click(cx.listener(
                                                                            move |this,
                                                                                  _,
                                                                                  window,
                                                                                  cx| {
                                                                                let start_v = this
                                                                                    .input_trim_start
                                                                                    .read(cx)
                                                                                    .value()
                                                                                    .trim()
                                                                                    .parse::<f64>()
                                                                                    .unwrap_or(0.0);
                                                                                let new_e = this
                                                                                    .playhead_sec
                                                                                    .max(0.5);
                                                                                let new_s = if start_v
                                                                                    >= new_e - 0.2
                                                                                {
                                                                                    0.0
                                                                                } else {
                                                                                    start_v
                                                                                };
                                                                                this.set_trim_range(
                                                                                    new_s, new_e,
                                                                                    window, cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                )
                                                                .child(
                                                                    Button::new("scrub-play-sel")
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .label("试看选区")
                                                                        .on_click(cx.listener(
                                                                            |this, _, window, cx| {
                                                                                this.play_selected_range(
                                                                                    window, cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                )
                                                                .child(
                                                                    Button::new("preset-last15")
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .label("后15s")
                                                                        .on_click(cx.listener(
                                                                            move |this,
                                                                                  _,
                                                                                  window,
                                                                                  cx| {
                                                                                let s = (dur - 15.0)
                                                                                    .max(0.0);
                                                                                this.set_trim_range(
                                                                                    s, dur, window,
                                                                                    cx,
                                                                                );
                                                                                this.seek_preview(
                                                                                    s, window, cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                )
                                                                .child(
                                                                    Button::new("preset-last30")
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .label("后30s")
                                                                        .on_click(cx.listener(
                                                                            move |this,
                                                                                  _,
                                                                                  window,
                                                                                  cx| {
                                                                                let s = (dur - 30.0)
                                                                                    .max(0.0);
                                                                                this.set_trim_range(
                                                                                    s, dur, window,
                                                                                    cx,
                                                                                );
                                                                                this.seek_preview(
                                                                                    s, window, cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .w(px(62.))
                                                                        .child(
                                                                            Input::new(
                                                                                &self
                                                                                    .input_trim_start,
                                                                            )
                                                                            .small(),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(p.text_muted)
                                                                        .child("–"),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .w(px(62.))
                                                                        .child(
                                                                            Input::new(
                                                                                &self.input_trim_end,
                                                                            )
                                                                            .small(),
                                                                        ),
                                                                )
                                                                .child(
                                                                    Button::new("btn-add-stitch")
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .icon(IconName::Plus)
                                                                        .label("入拼接")
                                                                        .on_click(cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                if cur_end
                                                                                    > cur_start + 0.2
                                                                                {
                                                                                    let lbl = format!(
                                                                                        "{}–{}",
                                                                                        format_timecode(
                                                                                            cur_start
                                                                                        ),
                                                                                        format_timecode(
                                                                                            cur_end
                                                                                        )
                                                                                    );
                                                                                    this.stitch_segments
                                                                                        .push((
                                                                                            cur_start,
                                                                                            cur_end,
                                                                                            lbl,
                                                                                        ));
                                                                                    this.show_toast(
                                                                                        format!(
                                                                                            "已加入拼接队列（当前 {} 段）",
                                                                                            this.stitch_segments.len()
                                                                                        ),
                                                                                        false,
                                                                                        cx,
                                                                                    );
                                                                                }
                                                                            },
                                                                        )),
                                                                ),
                                                        )
                                                        // Right: Quality Switcher + Export Clip CTA
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap_2()
                                                                .child(
                                                                    self.segmented_track(p)
                                                                        .child(
                                                                            self.seg_opt(
                                                                                "trim-mode-lossless",
                                                                                "无损",
                                                                                self.trim_export_mode
                                                                                    == TrimExportMode::Lossless,
                                                                                p,
                                                                            )
                                                                            .on_click(cx.listener(
                                                                                |this, _, _, cx| {
                                                                                    this.trim_export_mode =
                                                                                        TrimExportMode::Lossless;
                                                                                    cx.notify();
                                                                                },
                                                                            )),
                                                                        )
                                                                        .child(
                                                                            self.seg_opt(
                                                                                "trim-mode-10mb",
                                                                                "<10M",
                                                                                self.trim_export_mode
                                                                                    == TrimExportMode::Max10MB,
                                                                                p,
                                                                            )
                                                                            .on_click(cx.listener(
                                                                                |this, _, _, cx| {
                                                                                    this.trim_export_mode =
                                                                                        TrimExportMode::Max10MB;
                                                                                    cx.notify();
                                                                                },
                                                                            )),
                                                                        )
                                                                        .child(
                                                                            self.seg_opt(
                                                                                "trim-mode-25mb",
                                                                                "<25M",
                                                                                self.trim_export_mode
                                                                                    == TrimExportMode::Max25MB,
                                                                                p,
                                                                            )
                                                                            .on_click(cx.listener(
                                                                                |this, _, _, cx| {
                                                                                    this.trim_export_mode =
                                                                                        TrimExportMode::Max25MB;
                                                                                    cx.notify();
                                                                                },
                                                                            )),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .id("btn-run-trim")
                                                                        .cursor_pointer()
                                                                        .h(px(28.))
                                                                        .px_3()
                                                                        .rounded(px(7.))
                                                                        .bg(p.accent)
                                                                        .hover(|s| s.opacity(0.9))
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap_1p5()
                                                                        .text_xs()
                                                                        .font_bold()
                                                                        .text_color(rgb(0xffffff))
                                                                        .child(if self.trimming {
                                                                            "导出中...".to_string()
                                                                        } else {
                                                                            format!(
                                                                                "导出片段 ({:.1}s)",
                                                                                sel_len
                                                                            )
                                                                        })
                                                                        .on_click(cx.listener(
                                                                            |this, _, window, cx| {
                                                                                this.pause_preview();
                                                                                this.run_trim(
                                                                                    window, cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                ),
                                                        ),
                                                )
                                        })
                                        // Multi-segment stitch bar (when 1+ segments queued)
                                        .when(!self.stitch_segments.is_empty(), |studio| {
                                            studio.child(self.render_stitch_queue_bar(p, cx))
                                        }),
                                )
                            })
                            // D. Clean Single-Row Bottom Transport & Tool Strip (Insights Capture Layout)
                            .child(
                                div()
                                    .w_full()
                                    .px_4()
                                    .py_2()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    // Left: Play/Pause + Volume + Compact Slider + Timecode
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .id("scrub-play")
                                                    .cursor_pointer()
                                                    .size(px(30.))
                                                    .rounded(px(7.))
                                                    .hover(move |s| s.bg(pill_hover))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_color(p.text_primary)
                                                    .child(
                                                        Icon::new(if self.preview_playing {
                                                            IconName::Pause
                                                        } else {
                                                            IconName::Play
                                                        })
                                                        .size(px(15.)),
                                                    )
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.toggle_preview_play(window, cx);
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .id("preview-mute-btn")
                                                    .cursor_pointer()
                                                    .size(px(28.))
                                                    .rounded(px(7.))
                                                    .hover(move |s| s.bg(pill_hover))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_color(if muted {
                                                        p.text_muted
                                                    } else {
                                                        p.text_secondary
                                                    })
                                                    .child(
                                                        theater_icon(if muted {
                                                            TheaterIcon::VolumeX
                                                        } else {
                                                            TheaterIcon::Volume2
                                                        })
                                                        .size(px(15.)),
                                                    )
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.preview_muted = !this.preview_muted;
                                                        let eff = if this.preview_muted {
                                                            0.0
                                                        } else {
                                                            this.preview_volume
                                                        };
                                                        if let Some(ref player) =
                                                            this.preview_player
                                                        {
                                                            player.set_volume(eff);
                                                        }
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                div().w(px(72.)).child(
                                                    Slider::new(&self.slider_preview_vol)
                                                        .horizontal()
                                                        .w_full()
                                                        .bg(p.text_secondary),
                                                ),
                                            )
                                            .child(
                                                div()
                                                    .ml_2()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .text_xs()
                                                    .child(
                                                        div()
                                                            .font_semibold()
                                                            .text_color(p.text_primary)
                                                            .child(format_timecode(playhead)),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(p.text_muted)
                                                            .child("/"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(p.text_muted)
                                                            .child(format_timecode(dur)),
                                                    ),
                                            ),
                                    )
                                    // Right: [- 1x +] Zoom Stepper + [音轨] + [剪辑] + [高光] + [Fullscreen]
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            // [- 1x +] Zoom Stepper Pill
                                            .child(
                                                div()
                                                    .h(px(30.))
                                                    .rounded(px(7.))
                                                    .bg(pill_bg)
                                                    .border_1()
                                                    .border_color(if is_zoomed {
                                                        p.accent
                                                    } else {
                                                        pill_border
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .overflow_hidden()
                                                    .child(
                                                        div()
                                                            .id("zoom-out-btn")
                                                            .cursor_pointer()
                                                            .w(px(26.))
                                                            .h_full()
                                                            .hover(move |s| s.bg(pill_hover))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_color(p.text_secondary)
                                                            .child(
                                                                Icon::new(IconName::Minus)
                                                                    .size(px(11.)),
                                                            )
                                                            .on_click(cx.listener(
                                                                |this, _, window, cx| {
                                                                    let anchor = this.playhead_sec;
                                                                    this.zoom_timeline_by(
                                                                        1.5, anchor, window, cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("zoom-reset-btn")
                                                            .cursor_pointer()
                                                            .px_2()
                                                            .h_full()
                                                            .hover(move |s| s.bg(pill_hover))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_size(px(11.5))
                                                            .font_semibold()
                                                            .text_color(if is_zoomed {
                                                                p.purple
                                                            } else {
                                                                p.text_primary
                                                            })
                                                            .child(if is_zoomed {
                                                                format!("{:.1}x", zoom_x)
                                                            } else {
                                                                "1x".to_string()
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.apply_timeline_zoom(
                                                                        0.0, dur, window, cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("zoom-in-btn")
                                                            .cursor_pointer()
                                                            .w(px(26.))
                                                            .h_full()
                                                            .hover(move |s| s.bg(pill_hover))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_color(p.text_secondary)
                                                            .child(
                                                                Icon::new(IconName::Plus)
                                                                    .size(px(11.)),
                                                            )
                                                            .on_click(cx.listener(
                                                                |this, _, window, cx| {
                                                                    let anchor = this.playhead_sec;
                                                                    this.zoom_timeline_by(
                                                                        0.65, anchor, window, cx,
                                                                    );
                                                                },
                                                            )),
                                                    ),
                                            )
                                            // [音轨] Toggle Audio Waveform Pill
                                            .child(
                                                div()
                                                    .id("dock-toggle-audio")
                                                    .cursor_pointer()
                                                    .h(px(30.))
                                                    .px_2p5()
                                                    .rounded(px(7.))
                                                    .bg(if self.theater_audio_open {
                                                        p.accent_soft
                                                    } else {
                                                        Hsla::from(pill_bg)
                                                    })
                                                    .border_1()
                                                    .border_color(if self.theater_audio_open {
                                                        p.accent
                                                    } else {
                                                        pill_border
                                                    })
                                                    .hover(move |s| s.bg(pill_hover))
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(if self.theater_audio_open {
                                                        p.purple
                                                    } else {
                                                        p.text_primary
                                                    })
                                                    .child(
                                                        theater_icon(TheaterIcon::AudioWaveform)
                                                            .size(px(13.)),
                                                    )
                                                    .child("音轨")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.theater_audio_open =
                                                            !this.theater_audio_open;
                                                        cx.notify();
                                                    })),
                                            )
                                            // [剪辑] Toggle Inline Trim & Export Pill
                                            .child(
                                                div()
                                                    .id("dock-toggle-trim")
                                                    .cursor_pointer()
                                                    .h(px(30.))
                                                    .px_2p5()
                                                    .rounded(px(7.))
                                                    .bg(if self.theater_trim_open {
                                                        p.accent_soft
                                                    } else {
                                                        Hsla::from(pill_bg)
                                                    })
                                                    .border_1()
                                                    .border_color(if self.theater_trim_open {
                                                        p.accent
                                                    } else {
                                                        pill_border
                                                    })
                                                    .hover(move |s| s.bg(pill_hover))
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(if self.theater_trim_open {
                                                        p.purple
                                                    } else {
                                                        p.text_primary
                                                    })
                                                    .child(
                                                        theater_icon(TheaterIcon::Scissors)
                                                            .size(px(13.)),
                                                    )
                                                    .child("剪辑")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.theater_trim_open =
                                                            !this.theater_trim_open;
                                                        cx.notify();
                                                    })),
                                            )
                                            // [高光] Add Highlight Bookmark at Playhead
                                            .child(
                                                div()
                                                    .id("dock-add-highlight")
                                                    .cursor_pointer()
                                                    .h(px(30.))
                                                    .px_2p5()
                                                    .rounded(px(7.))
                                                    .bg(pill_bg)
                                                    .border_1()
                                                    .border_color(pill_border)
                                                    .hover(move |s| s.bg(pill_hover))
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(p.text_primary)
                                                    .child(
                                                        theater_icon(TheaterIcon::BookmarkPlus)
                                                            .size(px(13.))
                                                            .text_color(p.amber),
                                                    )
                                                    .child("记高光")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.add_theater_bookmark(cx);
                                                    })),
                                            )
                                            // Fullscreen Icon Button
                                            .child(
                                                div()
                                                    .id("preview-fs-btn")
                                                    .cursor_pointer()
                                                    .size(px(30.))
                                                    .rounded(px(7.))
                                                    .hover(move |s| s.bg(pill_hover))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_color(p.text_secondary)
                                                    .child(
                                                        Icon::new(IconName::Maximize)
                                                            .size(px(15.)),
                                                    )
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.toggle_preview_fullscreen(window, cx);
                                                    })),
                                            ),
                                    ),
                            ),
                    ),
            )
            // =====================================================================
            // RIGHT COLUMN: Full-Height Related Recordings & Match Highlights Rail
            // =====================================================================
            .child(
                div()
                    .w(px(308.))
                    .flex_shrink_0()
                    .h_full()
                    .bg(theater_bg)
                    .border_l_1()
                    .border_color(divider_col)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    // Clean Minimal Top Switcher (录像列表 | 本局高光)
                    .child(
                        div()
                            .h(px(50.))
                            .flex_shrink_0()
                            .px_3p5()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id("theater-tab-playlist")
                                            .cursor_pointer()
                                            .px_2p5()
                                            .py_1()
                                            .rounded(px(7.))
                                            .bg(if self.theater_right_tab
                                                == TheaterRightTab::Playlist
                                            {
                                                pill_bg
                                            } else {
                                                theater_bg
                                            })
                                            .hover(move |s| s.bg(row_hover))
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(if self.theater_right_tab
                                                == TheaterRightTab::Playlist
                                            {
                                                p.text_primary
                                            } else {
                                                p.text_muted
                                            })
                                            .child(format!("录像 ({})", playlist.len()))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.theater_right_tab = TheaterRightTab::Playlist;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("theater-tab-highlights")
                                            .cursor_pointer()
                                            .px_2p5()
                                            .py_1()
                                            .rounded(px(7.))
                                            .bg(if self.theater_right_tab
                                                == TheaterRightTab::Highlights
                                            {
                                                pill_bg
                                            } else {
                                                theater_bg
                                            })
                                            .hover(move |s| s.bg(row_hover))
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(if self.theater_right_tab
                                                == TheaterRightTab::Highlights
                                            {
                                                p.text_primary
                                            } else {
                                                p.text_muted
                                            })
                                            .child(if self.marks_loading
                                                && self.clip_marks.is_empty()
                                            {
                                                "高光扫描中".to_string()
                                            } else {
                                                format!("高光 ({})", self.clip_marks.len())
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.theater_right_tab =
                                                    TheaterRightTab::Highlights;
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .when(
                                self.theater_right_tab == TheaterRightTab::Highlights
                                    && has_highlights,
                                |hdr| {
                                    hdr.child(
                                        div()
                                            .id("btn-load-all-kills")
                                            .cursor_pointer()
                                            .px_2()
                                            .py(px(3.))
                                            .rounded(px(6.))
                                            .bg(p.accent_soft)
                                            .text_size(px(10.5))
                                            .font_semibold()
                                            .text_color(p.purple)
                                            .child(format!("全部拼接 ({total_hl})"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.theater_trim_open = true;
                                                this.load_all_kills_to_stitch(cx);
                                            })),
                                    )
                                },
                            ),
                    )
                    // Scrollable Rail Content
                    .child(match self.theater_right_tab {
                        TheaterRightTab::Playlist => div()
                            .id("theater-playlist-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_2p5()
                            .pb_4()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .children(playlist.into_iter().enumerate().map(|(pi, item)| {
                                let is_active = item.path == clip.path;
                                let item_clone = item.clone();
                                let thumb = self
                                    .thumb_cache
                                    .get(&item.path)
                                    .and_then(|v| v.clone());
                                let mark_cnt =
                                    self.marks_badge_cache.get(&item.path).copied().unwrap_or(0);
                                let badge_txt = item
                                    .clip_range_label
                                    .clone()
                                    .unwrap_or_else(|| storage::format_bytes(item.size_bytes));
                                let title_txt = format_playlist_title(item);
                                let date_txt = format_unix_short(item.modified_unix);

                                div()
                                    .id(("theater-pl-item", pi))
                                    .cursor_pointer()
                                    .w_full()
                                    .p_1p5()
                                    .rounded(px(8.))
                                    .bg(if is_active { row_active } else { theater_bg })
                                    .hover(move |s| {
                                        s.bg(if is_active { row_active } else { row_hover })
                                    })
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if !is_active {
                                            this.select_clip_for_trim(
                                                item_clone.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                    }))
                                    // Crisp 16:9 Thumbnail Card (116x65)
                                    .child(
                                        div()
                                            .relative()
                                            .w(px(116.))
                                            .h(px(65.))
                                            .flex_shrink_0()
                                            .rounded(px(6.))
                                            .overflow_hidden()
                                            .bg(rgb(0x0d1018))
                                            .when(is_active, |t| {
                                                t.border_1().border_color(p.accent)
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(if let Some(t_img) = thumb {
                                                img(t_img)
                                                    .w_full()
                                                    .h_full()
                                                    .object_fit(ObjectFit::Cover)
                                                    .into_any_element()
                                            } else {
                                                theater_icon(TheaterIcon::Film)
                                                    .size(px(18.))
                                                    .text_color(rgb(0x47506b))
                                                    .into_any_element()
                                            })
                                            .when(item.is_favorite, |t| {
                                                t.child(
                                                    div()
                                                        .absolute()
                                                        .top(px(4.))
                                                        .left(px(4.))
                                                        .size(px(16.))
                                                        .rounded_full()
                                                        .bg(rgba(0x000000b8))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .child(
                                                            Icon::new(IconName::StarFill)
                                                                .size(px(9.5))
                                                                .text_color(p.amber),
                                                        ),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .absolute()
                                                    .bottom(px(4.))
                                                    .right(px(4.))
                                                    .px_1p5()
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(rgba(0x000000cc))
                                                    .text_size(px(10.))
                                                    .font_semibold()
                                                    .text_color(rgb(0xffffff))
                                                    .child(badge_txt),
                                            ),
                                    )
                                    // Right Metadata Stack
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .h(px(65.))
                                            .py_0p5()
                                            .flex()
                                            .flex_col()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(if is_active {
                                                        p.purple
                                                    } else {
                                                        p.text_primary
                                                    })
                                                    .line_clamp(2)
                                                    .child(title_txt),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(p.text_muted)
                                                            .truncate()
                                                            .child(date_txt),
                                                    )
                                                    .when(mark_cnt > 0, |row| {
                                                        row.child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .px_1p5()
                                                                .py(px(1.))
                                                                .rounded(px(4.))
                                                                .bg(p.accent_soft)
                                                                .text_size(px(10.))
                                                                .font_semibold()
                                                                .text_color(p.purple)
                                                                .child(format!("{mark_cnt} 高光")),
                                                        )
                                                    }),
                                            ),
                                    )
                            }))
                            .into_any_element(),
                        TheaterRightTab::Highlights => div()
                            .id("events-drawer-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_2p5()
                            .pb_4()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .when(self.clip_marks.is_empty(), |d| {
                                d.child(
                                    div()
                                        .py_10()
                                        .px_3()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            theater_icon(TheaterIcon::Sparkles)
                                                .size(px(20.))
                                                .text_color(p.text_muted),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(p.text_secondary)
                                                .child("本局暂无高光标记"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(p.text_muted)
                                                .child("游戏中按 F8 或点击下方「记高光」添加"),
                                        ),
                                )
                            })
                            .children(self.clip_marks.iter().enumerate().map(|(mi, m)| {
                                let ts = m.video_sec;
                                let is_kill = m.kind == "kill";
                                let is_manual = m.kind == "manual" || crate::studio::is_down(&m.kind);
                                let icon_name = if is_kill {
                                    TheaterIcon::Bullet
                                } else if is_manual {
                                    TheaterIcon::StarFill
                                } else {
                                    TheaterIcon::Skull
                                };
                                let icon_col = if is_kill {
                                    p.purple
                                } else if is_manual {
                                    p.amber
                                } else {
                                    p.danger
                                };
                                let kind_tag = if crate::studio::is_down(&m.kind){"击倒"}else if is_kill {
                                    "击杀"
                                } else if is_manual {
                                    "书签"
                                } else {
                                    "阵亡"
                                };
                                div()
                                    .id(("hl-mark", mi))
                                    .cursor_pointer()
                                    .px_2p5()
                                    .py_2()
                                    .rounded(px(8.))
                                    .bg(dock_bg)
                                    .border_1()
                                    .border_color(if self.mark_selected==Some(mi){p.accent}else{divider_col})
                                    .hover(move |s| s.bg(row_hover))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.pick_mark(mi,window,cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .size(px(26.))
                                                    .rounded(px(6.))
                                                    .bg(pill_bg)
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        theater_icon(icon_name)
                                                            .size(px(13.5))
                                                            .text_color(icon_col),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_semibold()
                                                            .text_color(p.text_primary)
                                                            .truncate()
                                                            .child(m.label.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(10.5))
                                                            .text_color(p.text_muted)
                                                            .child(format!(
                                                                "{kind_tag} · 点击跳转"
                                                            )),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py(px(2.))
                                            .rounded(px(5.))
                                            .bg(pill_bg)
                                            .text_size(px(10.5))
                                            .font_semibold()
                                            .text_color(p.text_secondary)
                                            .child(format_timecode(ts)),
                                    )
                            }))
                            .into_any_element(),
                    }),
            )
    }

    fn jump_to_highlight(
        &mut self,
        ts: f64,
        is_positive: bool,
        preview_start: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A bookmark is a seek, not a play/pause action. Discard any previous
        // range-preview stop point, but leave the player and UI in sync.
        self.play_until_sec = None;
        let dur = self.selected_duration;
        let pre = if is_positive { 12.0 } else { 10.0 };
        let post = if is_positive { 5.0 } else { 3.0 };
        let ns = (ts - pre).max(0.0);
        let ne = (ts + post).min(dur);
        if self.timeline_view_end - self.timeline_view_start < dur - 1.0
            && (ns < self.timeline_view_start || ne > self.timeline_view_end)
        {
            self.apply_timeline_zoom((ns - 12.0).max(0.0), (ne + 12.0).min(dur), window, cx);
        }
        self.seek_preview(preview_start, window, cx);
        self.set_trim_range(ns, ne, window, cx);
    }

    /// Insights Capture signature highlight marker lane directly above the scrub bar,
    /// with clustered multi-kill count badges (`2`, `3`) and crisp downward ticks.
    fn render_marker_lane(
        &self,
        id_prefix: &'static str,
        clusters: &[MarkerCluster],
        _dur: f64,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hover_bg = if p.is_dark {
            rgba(0xffffff18)
        } else {
            rgba(0x00000010)
        };
        div()
            .relative()
            .w_full()
            .h(px(34.))
            .px_4()
            .pt_1p5()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h_full()
                    .children(clusters.iter().enumerate().map(|(ci, c)| {

                        let is_kill = c.kind == "kill";
                        let is_manual = c.kind == "manual" || crate::studio::is_down(&c.kind);

                        let icon_name = if is_kill {
                            TheaterIcon::Bullet
                        } else if is_manual {
                            TheaterIcon::StarFill
                        } else {
                            TheaterIcon::Skull
                        };
                        let icon_col = if is_kill {
                            if p.is_dark {
                                rgb(0xc4b5fd)
                            } else {
                                p.accent
                            }
                        } else if is_manual {
                            p.amber
                        } else {
                            p.danger
                        };
                        let first=c.members[0];
                        let selected=self.mark_selected.is_some_and(|i| c.members.contains(&i));
                        let count = c.count;

                        div()
                            .id((id_prefix, ci))
                            .when(selected,|d|d.bg(rgba(0x11bd8966)))
                            .when(count>1,|d|d.on_hover(cx.listener(move|this,b:&bool,_,cx|this.mark_hover(ci, false, *b, cx))))
                            .cursor_pointer()
                            .absolute()
                            .top_0()
                            .left(relative(c.frac))
                            .ml(px(-14.))
                            .w(px(28.))
                            .h(px(28.))
                            .rounded(px(6.))
                            .hover(move |s| s.bg(hover_bg))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_between()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick_mark(first,window,cx);
                            }))
                            .child(
                                div()
                                    .relative()
                                    .size(px(21.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(theater_icon(icon_name).size(px(15.)).text_color(icon_col))
                                    .when(count > 1, |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .bottom(px(-2.))
                                                .right(px(-3.))
                                                .min_w(px(13.))
                                                .h(px(13.))
                                                .px(px(2.))
                                                .rounded_full()
                                                .bg(p.accent)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(9.))
                                                .font_bold()
                                                .text_color(rgb(0xffffff))
                                                .child(count.to_string()),
                                        )
                                    }),
                            )
                            // Crisp downward pointer tick anchoring onto the progress track
                            .child(
                                div()
                                    .w(px(2.))
                                    .h(px(5.))
                                    .rounded_full()
                                    .bg(icon_col),
                            )
                    }))
                    .when_some(self.mark_hovered.and_then(|ci|clusters.get(ci).filter(|c|c.count>1).map(|c|(ci,c))),|d,(ci,c)|d.child(self.mark_popup(c,ci,cx))),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_waveform_strip(
        &self,
        dur: f64,
        view_s: f64,
        view_e: f64,
        view_span: f64,
        playhead: f64,
        cur_start: f64,
        cur_end: f64,
        accent_hsla: Hsla,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let wf = Arc::clone(&self.clip_waveform);
        let playhead_frac = ((playhead - view_s) / view_span).clamp(0.0, 0.996) as f32;
        let show_playhead_line = playhead >= view_s && playhead <= view_e;
        let range_l = ((cur_start - view_s) / view_span).clamp(0.0, 1.0) as f32;
        let range_r = ((cur_end - view_s) / view_span).clamp(0.0, 1.0) as f32;
        let line_col = p.purple;
        let fill_col = Hsla {
            a: 0.24,
            ..accent_hsla
        };
        let mid_col = rgba(0x9ca4ba28);
        let sel_bg = Hsla {
            a: 0.16,
            ..accent_hsla
        };
        let wf_is_empty = wf.is_empty();
        let well_bg = if p.is_dark {
            rgb(0x090b12)
        } else {
            p.surface_subtle
        };

        div()
            .relative()
            .w_full()
            .h(px(44.))
            .rounded(px(7.))
            .bg(well_bg)
            .border_1()
            .border_color(if p.is_dark {
                rgb(0x1b2030)
            } else {
                p.border_subtle
            })
            .overflow_hidden()
            .when(wf_is_empty, |d| {
                d.flex().items_center().justify_center().child(
                    div()
                        .text_xs()
                        .text_color(p.text_muted)
                        .child(if self.waveform_loading {
                            "正在提取音轨波形..."
                        } else {
                            "暂无音轨波形数据"
                        }),
                )
            })
            .when(!wf_is_empty, |d| {
                let wf_paint = wf.clone();
                d.when(range_r > range_l, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(range_l))
                            .w(relative((range_r - range_l).max(0.002)))
                            .bg(sel_bg),
                    )
                })
                .child(
                    gpui_kit::canvas(
                        move |_bounds, _win, _cx| {},
                        move |bounds, _state, window, _cx| {
                            let w: f32 = bounds.size.width.into();
                            let h: f32 = bounds.size.height.into();
                            if w < 4.0 || h < 4.0 || wf_paint.is_empty() {
                                return;
                            }
                            let x0: f32 = bounds.origin.x.into();
                            let y0: f32 = bounds.origin.y.into();
                            let mid_y = y0 + h * 0.5;
                            let max_amp = (h * 0.5 - 3.0).max(2.0);
                            let total_bins = wf_paint.len();
                            let n_pts = ((w / 2.5).round() as usize).clamp(48, 360);

                            let mut base = gpui_kit::PathBuilder::stroke(px(1.0));
                            base.move_to(gpui_kit::point(px(x0), px(mid_y)));
                            base.line_to(gpui_kit::point(px(x0 + w), px(mid_y)));
                            if let Ok(path) = base.build() {
                                window.paint_path(path, mid_col);
                            }

                            let mut ys: Vec<(f32, f32)> = Vec::with_capacity(n_pts);
                            for i in 0..n_pts {
                                let u0 = i as f64 / (n_pts - 1).max(1) as f64;
                                let u1 = ((i + 1) as f64 / n_pts as f64).min(1.0);
                                let t0 = view_s + u0 * view_span;
                                let t1 = view_s + u1 * view_span;
                                let f0 = (t0 / dur) * (total_bins - 1) as f64;
                                let f1 = (t1 / dur) * (total_bins - 1) as f64;
                                let amp = if f1 - f0 <= 1.2 {
                                    let idx_l = (f0.floor() as usize).min(total_bins - 1);
                                    let idx_r = (idx_l + 1).min(total_bins - 1);
                                    let frac = (f0 - f0.floor()).clamp(0.0, 1.0) as f32;
                                    wf_paint[idx_l] * (1.0 - frac) + wf_paint[idx_r] * frac
                                } else {
                                    let b0 = (f0.floor() as usize).min(total_bins - 1);
                                    let b1 = (f1.ceil() as usize).clamp(b0 + 1, total_bins);
                                    let step = ((b1 - b0) / 8).max(1);
                                    wf_paint[b0..b1]
                                        .iter()
                                        .step_by(step)
                                        .copied()
                                        .fold(0.0f32, f32::max)
                                };
                                let x = x0 + (u0 as f32) * w;
                                ys.push((x, amp * max_amp));
                            }

                            let mut area = gpui_kit::PathBuilder::fill();
                            if let Some(&(fx, fa)) = ys.first() {
                                area.move_to(gpui_kit::point(px(fx), px(mid_y - fa)));
                                for &(x, a) in ys.iter().skip(1) {
                                    area.line_to(gpui_kit::point(px(x), px(mid_y - a)));
                                }
                                for &(x, a) in ys.iter().rev() {
                                    area.line_to(gpui_kit::point(px(x), px(mid_y + a)));
                                }
                                area.close();
                                if let Ok(path) = area.build() {
                                    window.paint_path(path, fill_col);
                                }
                            }

                            let mut top_line = gpui_kit::PathBuilder::stroke(px(1.25));
                            let mut bot_line = gpui_kit::PathBuilder::stroke(px(1.25));
                            if let Some(&(fx, fa)) = ys.first() {
                                top_line.move_to(gpui_kit::point(px(fx), px(mid_y - fa)));
                                bot_line.move_to(gpui_kit::point(px(fx), px(mid_y + fa)));
                                for &(x, a) in ys.iter().skip(1) {
                                    top_line.line_to(gpui_kit::point(px(x), px(mid_y - a)));
                                    bot_line.line_to(gpui_kit::point(px(x), px(mid_y + a)));
                                }
                                if let Ok(path) = top_line.build() {
                                    window.paint_path(path, line_col);
                                }
                                if let Ok(path) = bot_line.build() {
                                    window.paint_path(path, line_col);
                                }
                            }
                        },
                    )
                    .w_full()
                    .h_full(),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .children((0..64usize).map(|si| {
                            let t_mid = view_s + ((si as f64 + 0.5) / 64.0) * view_span;
                            div()
                                .id(("wf-seek", si))
                                .cursor_pointer()
                                .flex_1()
                                .h_full()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.seek_preview(t_mid, window, cx);
                                }))
                        })),
                )
                .when(show_playhead_line, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(playhead_frac))
                            .w(px(1.5))
                            .bg(rgb(0xffffff)),
                    )
                })
            })
    }

    fn render_stitch_queue_bar(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let total_seg_dur: f64 = self
            .stitch_segments
            .iter()
            .map(|(s, e, _)| (e - s).max(0.0))
            .sum();
        let seg_cnt = self.stitch_segments.len();

        div()
            .p_2()
            .rounded(px(8.))
            .bg(if p.is_dark {
                rgb(0x141826)
            } else {
                p.surface_subtle
            })
            .border_1()
            .border_color(p.accent)
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_bold()
                            .text_color(p.purple)
                            .child(format!(
                                "多段高光拼接 ({seg_cnt} 段 · 共 {:.1}s)",
                                total_seg_dur
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Button::new("btn-clear-stitch")
                                    .ghost()
                                    .xsmall()
                                    .label("清空")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.stitch_segments.clear();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("btn-run-stitch")
                                    .cursor_pointer()
                                    .px_2p5()
                                    .py_1()
                                    .rounded(px(6.))
                                    .bg(p.accent)
                                    .text_xs()
                                    .font_bold()
                                    .text_color(rgb(0xffffff))
                                    .child(if self.trimming {
                                        "拼接中...".to_string()
                                    } else {
                                        format!("拼接导出 {seg_cnt} 段")
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pause_preview();
                                        this.run_stitch(window, cx);
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(self.stitch_segments.iter().enumerate().map(
                        |(si, (s, e, lbl))| {
                            let seg_s = *s;
                            let seg_e = *e;
                            div()
                                .id(("stitch-seg", si))
                                .cursor_pointer()
                                .px_2()
                                .py(px(2.))
                                .rounded(px(5.))
                                .bg(p.surface_subtle)
                                .border_1()
                                .border_color(p.border)
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(11.))
                                .text_color(p.text_primary)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pause_preview();
                                    this.set_trim_range(seg_s, seg_e, window, cx);
                                    this.seek_preview(seg_s, window, cx);
                                }))
                                .child(
                                    div()
                                        .font_bold()
                                        .text_color(p.purple)
                                        .child(format!("#{}", si + 1)),
                                )
                                .child(format!("{} ({:.1}s)", lbl, (seg_e - seg_s).max(0.0)))
                                .child(
                                    div()
                                        .id(("stitch-rm", si))
                                        .px_0p5()
                                        .text_color(p.text_muted)
                                        .child("×")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if si < this.stitch_segments.len() {
                                                this.stitch_segments.remove(si);
                                                cx.notify();
                                            }
                                        })),
                                )
                        },
                    )),
            )
    }

    /// True full-screen dark cinema video player (toggled via F / Fullscreen button / Esc)
    fn render_fullscreen_player(
        &self,
        clip: &RecordingItem,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dur = self.selected_duration.max(0.5);
        let playhead = self.playhead_sec;
        let muted = self.preview_muted || self.preview_volume <= 0.005;
        let view_s = self.timeline_view_start.clamp(0.0, dur);
        let view_e = self.timeline_view_end.clamp((view_s + 0.5).min(dur), dur);
        let clusters = cluster_highlight_marks(&self.clip_marks, view_s, view_e);
        let display_title = format_theater_title(clip);

        div()
            .size_full()
            .bg(rgb(0x000000))
            .flex()
            .flex_col()
            .relative()
            // Full-bleed 100% aspect-preserving video canvas
            .child(
                div()
                    .id("fs-video-stage")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .cursor_pointer()
                    .bg(rgb(0x000000))
                    .flex()
                    .items_center()
                    .justify_center()
                    .relative()
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.app_focus, cx);
                        this.toggle_preview_play(window, cx);
                    }))
                    .child(if let Some(ref frame_img) = self.preview_image {
                        img(frame_img.clone())
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    } else {
                        div()
                            .text_sm()
                            .text_color(rgb(0x8c95ad))
                            .child("正在硬件解码全屏画面...")
                            .into_any_element()
                    })
                    // Subtle floating top bar (title left, Exit Fullscreen right)
                    .child(
                        div()
                            .absolute()
                            .top(px(16.))
                            .left(px(22.))
                            .right(px(22.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(px(8.))
                                    .bg(rgba(0x090b12b8))
                                    .border_1()
                                    .border_color(rgba(0xffffff16))
                                    .text_xs()
                                    .font_bold()
                                    .text_color(rgb(0xffffff))
                                    .child(display_title),
                            )
                            .child(
                                div()
                                    .id("fs-exit-top")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(px(8.))
                                    .bg(rgba(0x090b12cc))
                                    .border_1()
                                    .border_color(rgba(0xffffff22))
                                    .hover(|s| s.bg(rgba(0x1c2236ee)))
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(rgb(0xffffff))
                                    .child(Icon::new(IconName::Minimize).size(px(12.)))
                                    .child("退出全屏 (Esc)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.exit_preview_fullscreen(window, cx);
                                    })),
                            ),
                    ),
            )
            // Sleek Cinema Bottom Transport Dock
            .child(
                div()
                    .w_full()
                    .bg(rgb(0x0b0d14))
                    .border_t_1()
                    .border_color(rgb(0x1a1e2e))
                    .flex()
                    .flex_col()
                    .child(self.mark_controls(cx))
                    .when(!clusters.is_empty(), |dock| {
                        dock.child(self.render_marker_lane("fs-mk", &clusters, dur, p, cx))
                    })
                    .child(
                        div()
                            .w_full()
                            .px_5()
                            .when(clusters.is_empty(), |el| el.pt_2p5())
                            .pb_1()
                            .child(
                                Slider::new(&self.slider_timeline)
                                    .horizontal()
                                    .w_full()
                                    .bg(p.accent),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .px_5()
                            .pb_2p5()
                            .pt_1()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("fs-play-btn")
                                            .cursor_pointer()
                                            .size(px(30.))
                                            .rounded(px(7.))
                                            .hover(|s| s.bg(rgb(0x1d2233)))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(rgb(0xffffff))
                                            .child(
                                                Icon::new(if self.preview_playing {
                                                    IconName::Pause
                                                } else {
                                                    IconName::Play
                                                })
                                                .size(px(15.)),
                                            )
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_preview_play(window, cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("fs-mute")
                                            .cursor_pointer()
                                            .size(px(28.))
                                            .rounded(px(7.))
                                            .hover(|s| s.bg(rgb(0x1d2233)))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(rgb(0xc8cfdf))
                                            .child(
                                                theater_icon(if muted {
                                                    TheaterIcon::VolumeX
                                                } else {
                                                    TheaterIcon::Volume2
                                                })
                                                .size(px(15.)),
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.preview_muted = !this.preview_muted;
                                                let eff = if this.preview_muted {
                                                    0.0
                                                } else {
                                                    this.preview_volume
                                                };
                                                if let Some(ref player) = this.preview_player {
                                                    player.set_volume(eff);
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div().w(px(80.)).child(
                                            Slider::new(&self.slider_preview_vol)
                                                .horizontal()
                                                .w_full()
                                                .bg(rgb(0xc8cfdf)),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .ml_2()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_xs()
                                            .child(
                                                div()
                                                    .font_semibold()
                                                    .text_color(rgb(0xffffff))
                                                    .child(format_timecode(playhead)),
                                            )
                                            .child(div().text_color(rgb(0x7c859e)).child("/"))
                                            .child(
                                                div()
                                                    .text_color(rgb(0x7c859e))
                                                    .child(format_timecode(dur)),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("fs-add-hl")
                                            .cursor_pointer()
                                            .h(px(28.))
                                            .px_2p5()
                                            .rounded(px(7.))
                                            .bg(rgb(0x181c2a))
                                            .border_1()
                                            .border_color(rgb(0x272e45))
                                            .hover(|s| s.bg(rgb(0x23293d)))
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(rgb(0xedf0f7))
                                            .child(
                                                theater_icon(TheaterIcon::BookmarkPlus)
                                                    .size(px(12.5))
                                                    .text_color(p.amber),
                                            )
                                            .child("记高光")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.add_theater_bookmark(cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("fs-exit-bot")
                                            .cursor_pointer()
                                            .size(px(30.))
                                            .rounded(px(7.))
                                            .hover(|s| s.bg(rgb(0x1d2233)))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(rgb(0xedf0f7))
                                            .child(Icon::new(IconName::Minimize).size(px(15.)))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.exit_preview_fullscreen(window, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
    }
}
