impl ClipLiteApp {
    /// Insights Capture inspired full-canvas Theater + Right Events Drawer + Bottom NLE Timeline Dock
    fn render_trim_share_panel(
        &self,
        clip: &RecordingItem,
        viewport: Size<Pixels>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dur = self.selected_duration.max(0.5);
        // Fill virtually the entire viewport height (TitleBar 42 + top bar 52 + NLE dock 216 + StatusBar 32 + gaps)
        let win_h = f32::from(viewport.height).max(640.0);
        let stitch_h = if self.stitch_segments.is_empty() {
            0.0
        } else {
            92.0
        };
        let stage_h = (win_h - 344.0 - stitch_h).max(340.0);

        let clip_path = clip.path.clone();
        let clip_play = clip.path.clone();
        let last_trim = self.last_trimmed_path.clone();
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
        let in_range = playhead >= cur_start - 0.05 && playhead <= cur_end + 0.05;
        let game_dot = game_accent_color(&clip.game_name, p);

        let view_s = self.timeline_view_start.clamp(0.0, dur);
        let view_e = self.timeline_view_end.clamp((view_s + 0.5).min(dur), dur);
        let view_span = (view_e - view_s).max(0.5);
        let zoom_x = (dur / view_span).max(1.0);
        let is_zoomed = zoom_x > 1.05;

        let kills_count = self.clip_marks.iter().filter(|m| m.kind == "kill").count();
        let manual_count = self.clip_marks.iter().filter(|m| m.kind == "manual").count();
        let has_highlights = kills_count > 0 || manual_count > 0;
        let total_hl = kills_count + manual_count;

        let muted = self.preview_muted || self.preview_volume <= 0.005;
        let vol_pct = if muted {
            0u32
        } else {
            (self.preview_volume * 100.0).round() as u32
        };

        let stage_bg = if p.is_dark { p.app_bg } else { rgb(0x11131a) };
        let dock_bg = if p.is_dark { p.chrome_bg } else { p.card_bg };
        let track_well = if p.is_dark { p.seg_track } else { p.surface_subtle };
        let drawer_bg = if p.is_dark { p.card_bg } else { p.card_bg };
        let hover_bg = p.row_hover;
        let accent_hsla = Hsla::from(p.accent);
        let badge_in_range_bg = Hsla { a: 0.82, ..accent_hsla };
        let badge_in_range_border = Hsla { l: (accent_hsla.l + 0.16).min(0.92), a: 0.50, ..accent_hsla };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            // 1. Insights Capture Top Theater Header Bar
            .child(
                div()
                    .w_full()
                    .px_3p5()
                    .py_2p5()
                    .rounded(px(12.))
                    .bg(drawer_bg)
                    .border_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    // Left: Back to Library + Game/Clip Metadata
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                div()
                                    .id("trim-back-btn")
                                    .cursor_pointer()
                                    .h(px(28.))
                                    .px_2p5()
                                    .rounded(px(7.))
                                    .bg(p.surface_subtle)
                                    .border_1()
                                    .border_color(p.border)
                                    .hover(move |s| s.bg(hover_bg))
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(p.text_primary)
                                    .child("← 返回录像库")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.preview_gen = this.preview_gen.wrapping_add(1);
                                        this.waveform_cancel
                                            .store(true, std::sync::atomic::Ordering::Release);
                                        this.preview_playing = false;
                                        this.preview_dragging = false;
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
                            .child(div().w(px(1.)).h(px(18.)).bg(p.border))
                            .child(div().size(px(8.)).rounded_full().bg(game_dot))
                            .child(
                                div()
                                    .text_sm()
                                    .font_bold()
                                    .text_color(p.text_primary)
                                    .child(clip.game_name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_muted)
                                    .child(clip.filename.clone()),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .bg(p.pill_bg)
                                    .border_1()
                                    .border_color(p.border_subtle)
                                    .text_size(px(11.))
                                    .font_semibold()
                                    .text_color(p.text_secondary)
                                    .child(format!(
                                        "{} · {}",
                                        clip.codec,
                                        storage::format_bytes(clip.size_bytes)
                                    )),
                            ),
                    )
                    // Right: Quick Share + Fullscreen + Export Quality Switcher + Primary Accent Export CTA
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("trim-fullscreen-top")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Play)
                                    .label("全屏 (F)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_preview_fullscreen(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("trim-preview")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .label("外部播放")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = storage::open_with_default_player(&clip_play) {
                                            this.notice = e.into();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Button::new("trim-share-orig")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Copy)
                                    .label("复制原片")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.share_file(&clip_path, cx);
                                    })),
                            )
                            .when_some(last_trim, |el, tp| {
                                let tp_play = tp.clone();
                                let tp_upload = tp.clone();
                                el.child(
                                    Button::new("trim-play-out")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Play)
                                        .label("播成品")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Err(e) =
                                                storage::open_with_default_player(&tp_play)
                                            {
                                                this.notice = e.into();
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    div()
                                        .id("trim-upload-out")
                                        .cursor_pointer()
                                        .h(px(28.))
                                        .px_2p5()
                                        .rounded(px(7.))
                                        .bg(p.accent_soft)
                                        .border_1()
                                        .border_color(p.accent)
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(p.purple)
                                        .child(Icon::new(IconName::Globe).size(px(12.)))
                                        .child(if self.uploading {
                                            "上传中..."
                                        } else {
                                            "上传拿链接"
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.upload_clip_link(tp_upload.clone(), window, cx);
                                        })),
                                )
                            })
                            .when_some(self.last_share_url.clone(), |el, url| {
                                let url_open = url.clone();
                                el.child(
                                    Button::new("trim-open-url")
                                        .xsmall()
                                        .icon(IconName::ExternalLink)
                                        .label("分享页")
                                        .on_click(cx.listener(move |_, _, _, _| {
                                            let _ = storage::open_with_default_player(&url_open);
                                        })),
                                )
                            })
                            .child(div().w(px(1.)).h(px(18.)).bg(p.border))
                            .child(
                                self.segmented_track(p)
                                    .child(
                                        self.seg_opt(
                                            "trim-mode-lossless",
                                            "无损原画",
                                            self.trim_export_mode == TrimExportMode::Lossless,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.trim_export_mode = TrimExportMode::Lossless;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        self.seg_opt(
                                            "trim-mode-10mb",
                                            "<10MB",
                                            self.trim_export_mode == TrimExportMode::Max10MB,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.trim_export_mode = TrimExportMode::Max10MB;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        self.seg_opt(
                                            "trim-mode-25mb",
                                            "<25MB",
                                            self.trim_export_mode == TrimExportMode::Max25MB,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.trim_export_mode = TrimExportMode::Max25MB;
                                            cx.notify();
                                        })),
                                    ),
                            )
                            .child(
                                div()
                                    .id("btn-run-trim")
                                    .cursor_pointer()
                                    .h(px(30.))
                                    .px_3p5()
                                    .rounded(px(8.))
                                    .bg(p.accent)
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .font_bold()
                                    .text_color(rgb(0xffffff))
                                    .child(if self.trimming {
                                        "导出中...".to_string()
                                    } else {
                                        match self.trim_export_mode {
                                            TrimExportMode::Lossless => {
                                                format!("导出高光 ({:.1}s)", sel_len)
                                            }
                                            TrimExportMode::Max10MB => "压缩 <10MB 导出".to_string(),
                                            TrimExportMode::Max25MB => "压缩 <25MB 导出".to_string(),
                                        }
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pause_preview();
                                        this.run_trim(window, cx);
                                    })),
                            ),
                    ),
            )
            // 2. Center Split: Left Deep-Black Theater Stage + Right 296px Insights Events & Segments Drawer
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_stretch()
                    .gap_3()
                    // Left: Immersive Full-Height Video Theater Stage (true aspect ratio via ObjectFit::Contain)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(stage_h))
                            .rounded(px(14.))
                            .bg(stage_bg)
                            .border_1()
                            .border_color(if in_range { p.accent } else { p.border_subtle })
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .relative()
                            .child(
                                div()
                                    .id("preview-canvas")
                                    .relative()
                                    .cursor_pointer()
                                    .w_full()
                                    .h_full()
                                    .bg(rgb(0x040509))
                                    .flex()
                                    .items_center()
                                    .justify_center()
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
                                            .text_xs()
                                            .text_color(rgb(0x8c95ad))
                                            .child("正在硬件解码视频预览画面...")
                                            .into_any_element()
                                    })
                                    // Top-left floating timecode pill
                                    .child(
                                        div()
                                            .absolute()
                                            .top(px(12.))
                                            .left(px(12.))
                                            .px_2p5()
                                            .py_1()
                                            .rounded(px(7.))
                                            .bg(rgba(0x0b0d14cc))
                                            .border_1()
                                            .border_color(rgba(0xffffff1a))
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(rgb(0xffffff))
                                            .child(format!(
                                                "{}  /  {}",
                                                format_timecode(playhead),
                                                format_timecode(dur)
                                            )),
                                    )
                                    // Top-right floating selection range badge
                                    .child(
                                        div()
                                            .absolute()
                                            .top(px(12.))
                                            .right(px(12.))
                                            .px_2()
                                            .py_1()
                                            .rounded(px(7.))
                                            .bg(if in_range {
                                                badge_in_range_bg
                                            } else {
                                                Hsla::from(rgba(0x0b0d14bb))
                                            })
                                            .border_1()
                                            .border_color(if in_range {
                                                badge_in_range_border
                                            } else {
                                                Hsla::from(rgba(0xffffff1a))
                                            })
                                            .text_size(px(11.))
                                            .font_semibold()
                                            .text_color(rgb(0xffffff))
                                            .child(if in_range {
                                                format!("● 选区内 ({:.1}s)", sel_len)
                                            } else {
                                                "选区外".to_string()
                                            }),
                                    )
                                    // Bottom-right floating Fullscreen toggle button
                                    .child(
                                        div()
                                            .id("preview-fs-btn")
                                            .cursor_pointer()
                                            .absolute()
                                            .bottom(px(12.))
                                            .right(px(12.))
                                            .px_2p5()
                                            .py_1()
                                            .rounded(px(7.))
                                            .bg(rgba(0x0b0d14cc))
                                            .border_1()
                                            .border_color(rgba(0xffffff24))
                                            .hover(|s| s.bg(rgba(0x1e2438ee)))
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(rgb(0xffffff))
                                            .child("⛶ 全屏观看 (F)")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.toggle_preview_fullscreen(window, cx);
                                            })),
                                    ),
                            ),
                    )
                    // Right: 296px Insights Capture Signature Events & Bookmarks Drawer (exact same height as stage)
                    .child(
                        div()
                            .w(px(296.))
                            .flex_shrink_0()
                            .h(px(stage_h))
                            .rounded(px(14.))
                            .bg(drawer_bg)
                            .border_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            // Drawer Header
                            .child(
                                div()
                                    .px_3p5()
                                    .py_2p5()
                                    .border_b_1()
                                    .border_color(p.border_subtle)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                Icon::new(IconName::Star)
                                                    .size(px(13.))
                                                    .text_color(p.purple),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_bold()
                                                    .text_color(p.text_primary)
                                                    .child(if self.marks_loading
                                                        && self.clip_marks.is_empty()
                                                    {
                                                        "扫描对局事件...".to_string()
                                                    } else {
                                                        format!(
                                                            "事件与高光 ({})",
                                                            self.clip_marks.len()
                                                        )
                                                    }),
                                            ),
                                    )
                                    .when(has_highlights, |d| {
                                        d.child(
                                            div()
                                                .id("btn-load-all-kills")
                                                .cursor_pointer()
                                                .px_2()
                                                .py(px(2.))
                                                .rounded(px(5.))
                                                .bg(p.accent_soft)
                                                .text_size(px(10.5))
                                                .font_semibold()
                                                .text_color(p.purple)
                                                .child(format!("全部拼接 ({total_hl})"))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.load_all_kills_to_stitch(cx);
                                                })),
                                        )
                                    }),
                            )
                            // Scrollable Event List
                            .child(
                                div()
                                    .id("events-drawer-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p_2p5()
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .when(self.clip_marks.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .py_6()
                                                .px_3()
                                                .flex()
                                                .flex_col()
                                                .items_center()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_medium()
                                                        .text_color(p.text_secondary)
                                                        .child("本局暂无自动高光标记"),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(p.text_muted)
                                                        .child("游戏中按 F8 记高光，或直接拖动下方时间轴框选"),
                                                ),
                                        )
                                    })
                                    .children(self.clip_marks.iter().enumerate().map(|(mi, m)| {
                                        let ts = m.video_sec;
                                        let is_kill = m.kind == "kill";
                                        let is_manual = m.kind == "manual";
                                        let dot_col = if is_kill {
                                            p.success
                                        } else if is_manual {
                                            p.amber
                                        } else {
                                            p.danger
                                        };
                                        let kind_tag = if is_kill {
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
                                            .rounded(px(9.))
                                            .bg(p.card_bg)
                                            .border_1()
                                            .border_color(p.border_subtle)
                                            .hover(move |s| s.bg(hover_bg))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.preview_playing = false;
                                                if let Some(ref player) = this.preview_player {
                                                    player.set_playing(false);
                                                }
                                                let pre = if is_kill || is_manual {
                                                    12.0
                                                } else {
                                                    10.0
                                                };
                                                let post = if is_kill || is_manual {
                                                    5.0
                                                } else {
                                                    3.0
                                                };
                                                let seek_t = (ts - 3.0).max(0.0);
                                                let ns = (ts - pre).max(0.0);
                                                let ne = (ts + post).min(dur);
                                                if this.timeline_view_end - this.timeline_view_start
                                                    < dur - 1.0
                                                    && (ns < this.timeline_view_start
                                                        || ne > this.timeline_view_end)
                                                {
                                                    this.apply_timeline_zoom(
                                                        (ns - 12.0).max(0.0),
                                                        (ne + 12.0).min(dur),
                                                        window,
                                                        cx,
                                                    );
                                                }
                                                this.seek_preview(seek_t, window, cx);
                                                this.set_trim_range(ns, ne, window, cx);
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .size(px(8.))
                                                            .rounded_full()
                                                            .flex_shrink_0()
                                                            .bg(dot_col),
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
                                                                        "{kind_tag} · 点此定位 ±12s"
                                                                    )),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .px_1p5()
                                                    .py(px(2.))
                                                    .rounded(px(5.))
                                                    .bg(p.surface_subtle)
                                                    .text_size(px(10.5))
                                                    .font_semibold()
                                                    .text_color(p.text_secondary)
                                                    .child(format_timecode(ts)),
                                            )
                                    })),
                            )
                            // Drawer Footer: Exact Inputs + Quick Presets + Stitch Queue
                            .child(
                                div()
                                    .p_2p5()
                                    .border_t_1()
                                    .border_color(p.border_subtle)
                                    .bg(dock_bg)
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    // Exact Start / End inputs
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_size(px(10.))
                                                            .text_color(p.text_muted)
                                                            .child("起点 (秒)"),
                                                    )
                                                    .child(
                                                        Input::new(&self.input_trim_start).small(),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_size(px(10.))
                                                            .text_color(p.text_muted)
                                                            .child("终点 (秒)"),
                                                    )
                                                    .child(
                                                        Input::new(&self.input_trim_end).small(),
                                                    ),
                                            ),
                                    )
                                    // Quick Range Presets + Add to Stitch
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_1()
                                            .child(
                                                Button::new("preset-first15")
                                                    .ghost()
                                                    .xsmall()
                                                    .label("前15s")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.set_trim_range(
                                                                0.0,
                                                                dur.min(15.0),
                                                                window,
                                                                cx,
                                                            );
                                                            this.seek_preview(0.0, window, cx);
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("preset-last15")
                                                    .ghost()
                                                    .xsmall()
                                                    .label("后15s")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            let s = (dur - 15.0).max(0.0);
                                                            this.set_trim_range(s, dur, window, cx);
                                                            this.seek_preview(s, window, cx);
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("preset-last30")
                                                    .ghost()
                                                    .xsmall()
                                                    .label("后30s")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            let s = (dur - 30.0).max(0.0);
                                                            this.set_trim_range(s, dur, window, cx);
                                                            this.seek_preview(s, window, cx);
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("btn-add-stitch")
                                                    .xsmall()
                                                    .icon(IconName::Plus)
                                                    .label("入队")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if cur_end > cur_start + 0.2 {
                                                            let lbl = format!(
                                                                "{}–{}",
                                                                format_timecode(cur_start),
                                                                format_timecode(cur_end)
                                                            );
                                                            this.stitch_segments.push((
                                                                cur_start, cur_end, lbl,
                                                            ));
                                                            this.notice = format!(
                                                                "已加入拼接队列（当前共 {} 段）",
                                                                this.stitch_segments.len()
                                                            )
                                                            .into();
                                                            cx.notify();
                                                        }
                                                    })),
                                            ),
                                    ),
                            ),
                    ),
            )
            // 3. Bottom Full-Width Insights Capture NLE Timeline & Waveform Dock
            .child(
                div()
                    .id("zoomable-timeline-area")
                    .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, window, cx| {
                        let dy = f32::from(ev.delta.pixel_delta(px(20.)).y);
                        if dy.abs() < 0.1 {
                            return;
                        }
                        let factor = if dy > 0.0 { 0.72 } else { 1.38 };
                        let anchor = this.playhead_sec;
                        this.zoom_timeline_by(factor, anchor, window, cx);
                        cx.stop_propagation();
                    }))
                    .w_full()
                    .p_3p5()
                    .rounded(px(14.))
                    .bg(dock_bg)
                    .border_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    // Row A: Transport Controls + Selected Range Pill + In/Out & Zoom Tools
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            // Left: Playback + Volume
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        Button::new("scrub-m5")
                                            .ghost()
                                            .xsmall()
                                            .label("-5s")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pause_preview();
                                                this.seek_preview(
                                                    this.playhead_sec - 5.0,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new("scrub-m1")
                                            .ghost()
                                            .xsmall()
                                            .label("-1s")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pause_preview();
                                                this.seek_preview(
                                                    this.playhead_sec - 1.0,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("scrub-play")
                                            .cursor_pointer()
                                            .h(px(30.))
                                            .px_3p5()
                                            .rounded_full()
                                            .bg(p.accent)
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .text_xs()
                                            .font_bold()
                                            .text_color(rgb(0xffffff))
                                            .child(
                                                Icon::new(if self.preview_playing {
                                                    IconName::Square
                                                } else {
                                                    IconName::Play
                                                })
                                                .size(px(11.)),
                                            )
                                            .child(if self.preview_playing {
                                                "暂停"
                                            } else {
                                                "播放"
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_preview_play(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("scrub-play-sel")
                                            .ghost()
                                            .xsmall()
                                            .label("试看选区")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.play_selected_range(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("scrub-p1")
                                            .ghost()
                                            .xsmall()
                                            .label("+1s")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pause_preview();
                                                this.seek_preview(
                                                    this.playhead_sec + 1.0,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new("scrub-p5")
                                            .ghost()
                                            .xsmall()
                                            .label("+5s")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pause_preview();
                                                this.seek_preview(
                                                    this.playhead_sec + 5.0,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(div().w(px(1.)).h(px(16.)).mx_1().bg(p.border_subtle))
                                    .child(
                                        Button::new("preview-mute-btn")
                                            .ghost()
                                            .xsmall()
                                            .icon(if muted {
                                                IconName::Ban
                                            } else {
                                                IconName::Bell
                                            })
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
                                        div().w(px(84.)).child(
                                            Slider::new(&self.slider_preview_vol)
                                                .horizontal()
                                                .w_full()
                                                .bg(p.accent),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .w(px(32.))
                                            .text_size(px(11.))
                                            .text_color(p.text_muted)
                                            .child(format!("{vol_pct}%")),
                                    ),
                            )
                            // Center: Selected Range Summary Capsule
                            .child(
                                div()
                                    .px_2p5()
                                    .py_1()
                                    .rounded_full()
                                    .bg(p.accent_soft)
                                    .border_1()
                                    .border_color(p.accent)
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(p.purple)
                                    .child(format!(
                                        "剪辑区间 {} → {}  ({:.1}s)",
                                        format_timecode(cur_start),
                                        format_timecode(cur_end),
                                        sel_len
                                    )),
                            )
                            // Right: Mark In / Out + Timeline Zoom
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new("mark-in")
                                            .xsmall()
                                            .label("[ 设起点")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let end_v = this
                                                    .input_trim_end
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .parse::<f64>()
                                                    .unwrap_or(dur);
                                                let new_s = this.playhead_sec;
                                                let new_e = if end_v <= new_s + 0.5 {
                                                    dur
                                                } else {
                                                    end_v
                                                };
                                                this.set_trim_range(new_s, new_e, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("mark-out")
                                            .xsmall()
                                            .label("设终点 ]")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let start_v = this
                                                    .input_trim_start
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .parse::<f64>()
                                                    .unwrap_or(0.0);
                                                let new_e = this.playhead_sec.max(0.5);
                                                let new_s = if start_v >= new_e - 0.2 {
                                                    0.0
                                                } else {
                                                    start_v
                                                };
                                                this.set_trim_range(new_s, new_e, window, cx);
                                            })),
                                    )
                                    .child(div().w(px(1.)).h(px(16.)).mx_1().bg(p.border_subtle))
                                    .child(
                                        Button::new("zoom-out-btn")
                                            .ghost()
                                            .xsmall()
                                            .label("−")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let anchor = this.playhead_sec;
                                                this.zoom_timeline_by(1.5, anchor, window, cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .px_1()
                                            .text_size(px(11.))
                                            .font_semibold()
                                            .text_color(if is_zoomed {
                                                p.purple
                                            } else {
                                                p.text_muted
                                            })
                                            .child(format!("{:.1}×", zoom_x)),
                                    )
                                    .child(
                                        Button::new("zoom-in-btn")
                                            .ghost()
                                            .xsmall()
                                            .label("+")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let anchor = this.playhead_sec;
                                                this.zoom_timeline_by(0.65, anchor, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("zoom-focus-btn")
                                            .ghost()
                                            .xsmall()
                                            .label("聚焦")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let pad = ((cur_end - cur_start) * 0.4).max(8.0);
                                                this.apply_timeline_zoom(
                                                    (cur_start - pad).max(0.0),
                                                    (cur_end + pad).min(dur),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .when(is_zoomed, |el| {
                                        el.child(
                                            Button::new("zoom-reset-btn")
                                                .xsmall()
                                                .label("1×")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.apply_timeline_zoom(
                                                            0.0, dur, window, cx,
                                                        );
                                                    },
                                                )),
                                        )
                                    }),
                            ),
                    )
                    // Row B: Unified Deep-Black Multi-Track Timeline Well (Playhead + Violet Waveform + Dual-Handle Trim + Event Pins)
                    .child(
                        div()
                            .w_full()
                            .p_2p5()
                            .rounded(px(10.))
                            .bg(track_well)
                            .border_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .flex_col()
                            .gap_2()
                            // Track 1: Main Scrubber
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .w(px(56.))
                                            .text_size(px(11.))
                                            .font_semibold()
                                            .text_color(if is_zoomed {
                                                p.purple
                                            } else {
                                                p.text_primary
                                            })
                                            .child(format_timecode(if is_zoomed {
                                                view_s
                                            } else {
                                                playhead
                                            })),
                                    )
                                    .child(
                                        div().flex_1().child(
                                            Slider::new(&self.slider_timeline)
                                                .horizontal()
                                                .w_full(),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .w(px(56.))
                                            .text_size(px(11.))
                                            .text_right()
                                            .text_color(if is_zoomed {
                                                p.purple
                                            } else {
                                                p.text_muted
                                            })
                                            .child(format_timecode(view_e)),
                                    ),
                            )
                            // Track 2: Electric Violet Symmetric Audio Waveform (Synced to Zoom)
                            .when(!self.clip_waveform.is_empty() || self.waveform_loading, |el| {
                                let wf = Arc::clone(&self.clip_waveform);
                                let playhead_frac =
                                    ((playhead - view_s) / view_span).clamp(0.0, 0.996) as f32;
                                let show_playhead_line =
                                    playhead >= view_s && playhead <= view_e;
                                let range_l =
                                    ((cur_start - view_s) / view_span).clamp(0.0, 1.0) as f32;
                                let range_r =
                                    ((cur_end - view_s) / view_span).clamp(0.0, 1.0) as f32;
                                let line_col = p.purple;
                                let fill_col = Hsla { a: 0.24, ..accent_hsla };
                                let mid_col = rgba(0x9ca4ba28);
                                let sel_bg = Hsla { a: 0.14, ..accent_hsla };
                                let wf_is_empty = wf.is_empty();

                                el.child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .child(
                                            div()
                                                .w(px(56.))
                                                .text_size(px(10.5))
                                                .text_color(p.text_muted)
                                                .child(if self.waveform_loading && wf_is_empty {
                                                    "分析音轨"
                                                } else {
                                                    "音频波形"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .relative()
                                                .flex_1()
                                                .h(px(40.))
                                                .rounded(px(7.))
                                                .bg(p.app_bg)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .overflow_hidden()
                                                .when(wf_is_empty, |d| {
                                                    d.flex().items_center().justify_center().child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(p.text_muted)
                                                            .child("正在提取音轨波形..."),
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
                                                                .w(relative(
                                                                    (range_r - range_l).max(0.002),
                                                                ))
                                                                .bg(sel_bg),
                                                        )
                                                    })
                                                    .child(
                                                        gpui_kit::canvas(
                                                            move |_bounds, _win, _cx| {},
                                                            move |bounds, _state, window, _cx| {
                                                                let w: f32 =
                                                                    bounds.size.width.into();
                                                                let h: f32 =
                                                                    bounds.size.height.into();
                                                                if w < 4.0
                                                                    || h < 4.0
                                                                    || wf_paint.is_empty()
                                                                {
                                                                    return;
                                                                }
                                                                let x0: f32 =
                                                                    bounds.origin.x.into();
                                                                let y0: f32 =
                                                                    bounds.origin.y.into();
                                                                let mid_y = y0 + h * 0.5;
                                                                let max_amp =
                                                                    (h * 0.5 - 3.0).max(2.0);
                                                                let total_bins = wf_paint.len();
                                                                let n_pts = ((w / 2.5).round()
                                                                    as usize)
                                                                    .clamp(48, 360);

                                                                let mut base =
                                                                    gpui_kit::PathBuilder::stroke(
                                                                        px(1.0),
                                                                    );
                                                                base.move_to(gpui_kit::point(
                                                                    px(x0),
                                                                    px(mid_y),
                                                                ));
                                                                base.line_to(gpui_kit::point(
                                                                    px(x0 + w),
                                                                    px(mid_y),
                                                                ));
                                                                if let Ok(path) = base.build() {
                                                                    window.paint_path(
                                                                        path, mid_col,
                                                                    );
                                                                }

                                                                let mut ys: Vec<(f32, f32)> =
                                                                    Vec::with_capacity(n_pts);
                                                                for i in 0..n_pts {
                                                                    let u0 = i as f64
                                                                        / (n_pts - 1).max(1) as f64;
                                                                    let u1 = ((i + 1) as f64
                                                                        / n_pts as f64)
                                                                        .min(1.0);
                                                                    let t0 =
                                                                        view_s + u0 * view_span;
                                                                    let t1 =
                                                                        view_s + u1 * view_span;
                                                                    let f0 = (t0 / dur)
                                                                        * (total_bins - 1) as f64;
                                                                    let f1 = (t1 / dur)
                                                                        * (total_bins - 1) as f64;
                                                                    let amp = if f1 - f0 <= 1.2 {
                                                                        let idx_l = (f0.floor()
                                                                            as usize)
                                                                            .min(total_bins - 1);
                                                                        let idx_r = (idx_l + 1)
                                                                            .min(total_bins - 1);
                                                                        let frac = (f0 - f0.floor())
                                                                            .clamp(0.0, 1.0)
                                                                            as f32;
                                                                        wf_paint[idx_l]
                                                                            * (1.0 - frac)
                                                                            + wf_paint[idx_r] * frac
                                                                    } else {
                                                                        let b0 = (f0.floor()
                                                                            as usize)
                                                                            .min(total_bins - 1);
                                                                        let b1 = (f1.ceil()
                                                                            as usize)
                                                                            .clamp(
                                                                                b0 + 1, total_bins,
                                                                            );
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

                                                                let mut area =
                                                                    gpui_kit::PathBuilder::fill();
                                                                if let Some(&(fx, fa)) = ys.first()
                                                                {
                                                                    area.move_to(gpui_kit::point(
                                                                        px(fx),
                                                                        px(mid_y - fa),
                                                                    ));
                                                                    for &(x, a) in ys.iter().skip(1)
                                                                    {
                                                                        area.line_to(
                                                                            gpui_kit::point(
                                                                                px(x),
                                                                                px(mid_y - a),
                                                                            ),
                                                                        );
                                                                    }
                                                                    for &(x, a) in ys.iter().rev() {
                                                                        area.line_to(
                                                                            gpui_kit::point(
                                                                                px(x),
                                                                                px(mid_y + a),
                                                                            ),
                                                                        );
                                                                    }
                                                                    area.close();
                                                                    if let Ok(path) = area.build() {
                                                                        window.paint_path(
                                                                            path, fill_col,
                                                                        );
                                                                    }
                                                                }

                                                                let mut top_line =
                                                                    gpui_kit::PathBuilder::stroke(
                                                                        px(1.25),
                                                                    );
                                                                let mut bot_line =
                                                                    gpui_kit::PathBuilder::stroke(
                                                                        px(1.25),
                                                                    );
                                                                if let Some(&(fx, fa)) = ys.first()
                                                                {
                                                                    top_line.move_to(
                                                                        gpui_kit::point(
                                                                            px(fx),
                                                                            px(mid_y - fa),
                                                                        ),
                                                                    );
                                                                    bot_line.move_to(
                                                                        gpui_kit::point(
                                                                            px(fx),
                                                                            px(mid_y + fa),
                                                                        ),
                                                                    );
                                                                    for &(x, a) in ys.iter().skip(1)
                                                                    {
                                                                        top_line.line_to(
                                                                            gpui_kit::point(
                                                                                px(x),
                                                                                px(mid_y - a),
                                                                            ),
                                                                        );
                                                                        bot_line.line_to(
                                                                            gpui_kit::point(
                                                                                px(x),
                                                                                px(mid_y + a),
                                                                            ),
                                                                        );
                                                                    }
                                                                    if let Ok(path) =
                                                                        top_line.build()
                                                                    {
                                                                        window.paint_path(
                                                                            path, line_col,
                                                                        );
                                                                    }
                                                                    if let Ok(path) =
                                                                        bot_line.build()
                                                                    {
                                                                        window.paint_path(
                                                                            path, line_col,
                                                                        );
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
                                                                let t_mid = view_s
                                                                    + ((si as f64 + 0.5) / 64.0)
                                                                        * view_span;
                                                                div()
                                                                    .id(("wf-seek", si))
                                                                    .cursor_pointer()
                                                                    .flex_1()
                                                                    .h_full()
                                                                    .on_click(cx.listener(
                                                                        move |this, _, window, cx| {
                                                                            this.seek_preview(
                                                                                t_mid, window, cx,
                                                                            );
                                                                        },
                                                                    ))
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
                                                }),
                                        )
                                        .child(
                                            div()
                                                .w(px(56.))
                                                .text_size(px(10.5))
                                                .text_right()
                                                .text_color(p.text_muted)
                                                .child("滚轮缩放"),
                                        ),
                                )
                            })
                            // Track 3: Violet Dual-Handle Trim Range + Event Marker Pins
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .w(px(56.))
                                            .text_size(px(10.5))
                                            .font_semibold()
                                            .text_color(p.purple)
                                            .child("裁剪区间"),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                Slider::new(&self.slider_trim_range)
                                                    .horizontal()
                                                    .w_full()
                                                    .bg(p.accent),
                                            )
                                            .when(!self.clip_marks.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .relative()
                                                        .w_full()
                                                        .h(px(7.))
                                                        .children(
                                                            self.clip_marks.iter().filter_map(|m| {
                                                                if m.video_sec < view_s
                                                                    || m.video_sec > view_e
                                                                {
                                                                    return None;
                                                                }
                                                                let frac = ((m.video_sec - view_s)
                                                                    / view_span)
                                                                    .clamp(0.0, 0.995)
                                                                    as f32;
                                                                let col = if m.kind == "kill" {
                                                                    p.success
                                                                } else if m.kind == "manual" {
                                                                    p.amber
                                                                } else {
                                                                    p.danger
                                                                };
                                                                Some(
                                                                    div()
                                                                        .absolute()
                                                                        .top_0()
                                                                        .left(relative(frac))
                                                                        .size(px(7.))
                                                                        .rounded_full()
                                                                        .bg(col),
                                                                )
                                                            }),
                                                        ),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .w(px(56.))
                                            .text_size(px(11.))
                                            .font_bold()
                                            .text_right()
                                            .text_color(p.purple)
                                            .child(format!("{:.1}s", sel_len)),
                                    ),
                            ),
                    )
                    // Row C: Multi-Segment Highlight Stitch Queue (when 1+ segments queued)
                    .when(!self.stitch_segments.is_empty(), |el| {
                        let total_seg_dur: f64 = self
                            .stitch_segments
                            .iter()
                            .map(|(s, e, _)| (e - s).max(0.0))
                            .sum();
                        let seg_cnt = self.stitch_segments.len();
                        el.child(
                            div()
                                .p_2p5()
                                .rounded(px(10.))
                                .bg(p.card_bg)
                                .border_1()
                                .border_color(p.accent)
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_bold()
                                                        .text_color(p.purple)
                                                        .child(format!(
                                                            "多段高光拼接队列 ({seg_cnt} 段 · 共 {:.1}s)",
                                                            total_seg_dur
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(p.text_muted)
                                                        .child("点击片段跳转，点 × 移除"),
                                                ),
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
                                                        .px_3()
                                                        .py_1()
                                                        .rounded(px(7.))
                                                        .bg(p.accent)
                                                        .text_xs()
                                                        .font_bold()
                                                        .text_color(rgb(0xffffff))
                                                        .child(if self.trimming {
                                                            "拼接中...".to_string()
                                                        } else {
                                                            format!("拼接导出 {seg_cnt} 段")
                                                        })
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.pause_preview();
                                                                this.run_stitch(window, cx);
                                                            },
                                                        )),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_1p5()
                                        .children(self.stitch_segments.iter().enumerate().map(
                                            |(si, (s, e, lbl))| {
                                                let seg_s = *s;
                                                let seg_e = *e;
                                                div()
                                                    .id(("stitch-seg", si))
                                                    .cursor_pointer()
                                                    .px_2()
                                                    .py_0p5()
                                                    .rounded(px(6.))
                                                    .bg(p.surface_subtle)
                                                    .border_1()
                                                    .border_color(p.border)
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .text_xs()
                                                    .text_color(p.text_primary)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.pause_preview();
                                                            this.set_trim_range(
                                                                seg_s, seg_e, window, cx,
                                                            );
                                                            this.seek_preview(seg_s, window, cx);
                                                        },
                                                    ))
                                                    .child(
                                                        div()
                                                            .font_bold()
                                                            .text_color(p.purple)
                                                            .child(format!("#{}", si + 1)),
                                                    )
                                                    .child(format!(
                                                        "{} ({:.1}s)",
                                                        lbl,
                                                        (seg_e - seg_s).max(0.0)
                                                    ))
                                                    .child(
                                                        div()
                                                            .id(("stitch-rm", si))
                                                            .px_1()
                                                            .text_color(p.text_muted)
                                                            .child("×")
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    if si < this.stitch_segments.len()
                                                                    {
                                                                        this.stitch_segments
                                                                            .remove(si);
                                                                        cx.notify();
                                                                    }
                                                                },
                                                            )),
                                                    )
                                            },
                                        )),
                                ),
                        )
                    })
                    // Row D: Subtle Keyboard Shortcuts Footer
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(11.))
                            .text_color(p.text_muted)
                            .child("Space 播放/暂停 · F 全屏 · ←/→ 微调 · I / O 设起终点 · 滚轮缩放时间轴 · Esc 返回")
                            .child(match self.trim_export_mode {
                                TrimExportMode::Lossless => "当前导出模式：无损原画流复制",
                                TrimExportMode::Max10MB => "当前导出模式：智能压缩至 10 MB 内",
                                TrimExportMode::Max25MB => "当前导出模式：智能压缩至 25 MB 内",
                            }),
                    ),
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
        let vol_pct = if muted {
            0u32
        } else {
            (self.preview_volume * 100.0).round() as u32
        };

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
                            .top(px(14.))
                            .left(px(18.))
                            .right(px(18.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(px(8.))
                                    .bg(rgba(0x0b0d14bb))
                                    .border_1()
                                    .border_color(rgba(0xffffff1a))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_bold()
                                            .text_color(rgb(0xffffff))
                                            .child(clip.game_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(0x9ca4ba))
                                            .child(clip.filename.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .id("fs-exit-top")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(px(8.))
                                    .bg(rgba(0x0b0d14cc))
                                    .border_1()
                                    .border_color(rgba(0xffffff26))
                                    .hover(|s| s.bg(rgba(0x1f253aee)))
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(rgb(0xffffff))
                                    .child("✕ 退出全屏 (F / Esc)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.exit_preview_fullscreen(window, cx);
                                    })),
                            ),
                    ),
            )
            // Compact sleek bottom cinema transport bar
            .child(
                div()
                    .w_full()
                    .px_5()
                    .py_2p5()
                    .bg(rgb(0x0b0d14))
                    .border_t_1()
                    .border_color(rgb(0x1d2233))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Button::new("fs-m5")
                            .ghost()
                            .xsmall()
                            .label("-5s")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pause_preview();
                                this.seek_preview(this.playhead_sec - 5.0, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("fs-play-btn")
                            .cursor_pointer()
                            .h(px(30.))
                            .px_3p5()
                            .rounded_full()
                            .bg(p.accent)
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .font_bold()
                            .text_color(rgb(0xffffff))
                            .child(
                                Icon::new(if self.preview_playing {
                                    IconName::Square
                                } else {
                                    IconName::Play
                                })
                                .size(px(11.)),
                            )
                            .child(if self.preview_playing {
                                "暂停"
                            } else {
                                "播放"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_preview_play(window, cx);
                            })),
                    )
                    .child(
                        Button::new("fs-p5")
                            .ghost()
                            .xsmall()
                            .label("+5s")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pause_preview();
                                this.seek_preview(this.playhead_sec + 5.0, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .w(px(56.))
                            .text_xs()
                            .font_semibold()
                            .text_color(rgb(0xedf0f7))
                            .child(format_timecode(playhead)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(Slider::new(&self.slider_timeline).horizontal().w_full()),
                    )
                    .child(
                        div()
                            .w(px(56.))
                            .text_xs()
                            .text_right()
                            .text_color(rgb(0x9ca4ba))
                            .child(format_timecode(dur)),
                    )
                    .child(
                        Button::new("fs-mute")
                            .ghost()
                            .xsmall()
                            .icon(if muted {
                                IconName::Ban
                            } else {
                                IconName::Bell
                            })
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
                                .bg(p.accent),
                        ),
                    )
                    .child(
                        div()
                            .w(px(34.))
                            .text_size(px(11.))
                            .text_color(rgb(0x9ca4ba))
                            .child(format!("{vol_pct}%")),
                    )
                    .child(
                        div()
                            .id("fs-exit-bot")
                            .cursor_pointer()
                            .px_2p5()
                            .py_1()
                            .rounded(px(7.))
                            .bg(rgb(0x1b2135))
                            .border_1()
                            .border_color(rgb(0x2d3654))
                            .text_xs()
                            .font_semibold()
                            .text_color(rgb(0xedf0f7))
                            .child("退出全屏")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.exit_preview_fullscreen(window, cx);
                            })),
                    ),
            )
    }
}
