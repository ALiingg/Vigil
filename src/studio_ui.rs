fn sector_image(index: usize) -> Option<Arc<RenderImage>> {
    static ART: std::sync::OnceLock<Vec<Arc<RenderImage>>> = std::sync::OnceLock::new();
    if index == 0 {
        return None;
    }
    ART.get_or_init(|| {
        let Ok(sheet) = image::load_from_memory(include_bytes!("../assets/sectors.png")) else {
            return vec![];
        };
        let h = sheet.height() / 2;
        [0, h + 4]
            .into_iter()
            .map(|y| {
                let mut buf = sheet.crop_imm(0, y, sheet.width(), h - 6).into_rgba8();
                for pixel in buf.pixels_mut() {
                    pixel.0.swap(0, 2);
                }
                Arc::new(RenderImage::new(vec![image::Frame::new(buf)]))
            })
            .collect()
    })
    .get(index - 1)
    .cloned()
}

impl ClipLiteApp {
    fn studio_background(&self) -> Option<Arc<RenderImage>> {
        if self.studio.scene == crate::wallpaper::CUSTOM {
            self.custom_wallpaper.clone()
        } else {
            sector_image(self.studio.scene)
        }
    }

    fn set_studio_scene(&mut self, scene: usize, cx: &mut Context<Self>) {
        if self.studio.scene != scene {
            let mut next = self.studio;
            next.scene = scene;
            if next.save().is_err() {
                self.show_toast("背景设置未保存，重启后将恢复", true, cx);
            }
            self.studio = next;
        }
        cx.notify();
    }

    fn load_wallpaper(&mut self, choose: bool, win: &mut Window, cx: &mut Context<Self>) {
        if self.wallpaper_busy {
            return;
        }
        self.wallpaper_busy = true;
        cx.notify();
        cx.spawn_in(win, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let cache = crate::wallpaper::cache_path();
                    let decoded = if choose {
                        let selected = picker::pick_wallpaper_blocking()?;
                        crate::wallpaper::load(std::path::Path::new(&selected), Some(&cache))
                    } else {
                        crate::wallpaper::load(&cache, None)
                    };
                    Some(decoded.map(|mut pixels| {
                        // GPUI expects BGRA; keep the on-disk PNG in RGBA.
                        for pixel in pixels.pixels_mut() {
                            pixel.0.swap(0, 2);
                        }
                        pixels
                    }))
                })
                .await;
            let _ = this.update_in(cx, |this, win, cx| {
                this.wallpaper_busy = false;
                match result {
                    Some(Ok(pixels)) => {
                        let image = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
                        if let Some(old) = this.custom_wallpaper.replace(image) {
                            let _ = win.drop_image(old);
                        }
                        this.set_studio_scene(crate::wallpaper::CUSTOM, cx);
                    }
                    Some(Err(err)) => {
                        if !choose {
                            this.set_studio_scene(0, cx);
                        }
                        this.show_toast(err, true, cx);
                    }
                    None => {} // Canceled: leave current selection intact.
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn studio_bar(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let opt = self.studio;
        let path = self.inspected_clip_path.clone().or_else(|| {
            self.recordings
                .iter()
                .find(|r| !r.is_clip && r.game_name.to_lowercase().contains("rainbowsix"))
                .map(|r| r.path.clone())
        });
        let busy = self.studio_busy;
        let mut bar = div()
            .w_full()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .text_xs()
            .text_color(p.text_secondary)
            .child(
                div()
                    .text_color(p.accent)
                    .font_semibold()
                    .child("彩六自动剪辑"),
            );
        for (i, label) in crate::studio::MODES.iter().enumerate() {
            bar = bar.child(
                Button::new(("studio-mode", i))
                    .small()
                    .map(|b| {
                        if i == opt.mode {
                            b.primary()
                        } else {
                            b.ghost()
                        }
                    })
                    .label(*label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut next = this.studio;
                        next.mode = i;
                        if next.save().is_err() {
                            this.show_toast("无法保存剪辑设置", true, cx);
                            return;
                        }
                        this.studio = next;
                        this.show_toast(
                            if i == 3 {
                                "录制彩六时按 Alt+F8 补记击倒，结束后自动剪辑"
                            } else if i == 0 {
                                "自动剪辑已关闭"
                            } else {
                                "新对局录制结束后自动剪辑 · 前 8 秒 / 后 4 秒"
                            },
                            false,
                            cx,
                        );
                    })),
            );
        }
        if opt.mode > 0 {
            if let Some(src) = path.filter(|path| {
                self.recordings.iter().any(|r| {
                    r.path == *path
                        && !r.is_clip
                        && r.game_name.to_ascii_lowercase().contains("rainbowsix")
                })
            }) {
                bar = bar.child(
                    Button::new("studio-recut")
                        .small()
                        .label(if busy {
                            "正在剪辑…"
                        } else {
                            "剪辑选中原片"
                        })
                        .on_click(cx.listener(move |this, _, win, cx| {
                            if this.studio_busy || this.studio.mode == 0 {
                                return;
                            }
                            if this.snap.recording
                                && this.snap.active_file.eq_ignore_ascii_case(&src)
                            {
                                this.show_toast("请等录制结束", true, cx);
                                return;
                            }
                            this.studio_busy = true;
                            let path = src.clone();
                            let mode = this.studio.mode;
                            let dir = this.snap.config.r6_dir.clone();
                            cx.spawn_in(win, async move |this, cx| {
                                let res = cx
                                    .background_executor()
                                    .spawn(async move {
                                        let dur = clipper::get_mp4_duration_sec(&path)
                                            .ok_or("无法读取视频时长".to_string())?;
                                        let marks = r6_rec::load_or_extract_marks(&path, dur, &dir);
                                        crate::studio::export(&path, dur, mode, &marks)
                                    })
                                    .await;
                                let _ = this.update_in(cx, |this, win, cx| {
                                    this.studio_busy = false;
                                    this.engine.refresh_recordings();
                                    this.recordings = this.engine.recordings();
                                    this.ensure_thumbnails_loaded(win, cx);
                                    match res {
                                        Ok(files) => this.show_toast(
                                            format!("已生成 {} 份集锦 · 原片保留", files.len()),
                                            false,
                                            cx,
                                        ),
                                        Err(e) => this.show_toast(e, true, cx),
                                    }
                                });
                            })
                            .detach();
                            cx.notify();
                        })),
                );
            }
        }
        bar = bar
            .child(div().flex_1())
            .child(
                Button::new("studio-theme")
                    .small()
                    .label(format!("背景：{}  ›", crate::studio::SCENES[opt.scene]))
                    .on_click(cx.listener(|this, _, win, cx| {
                        if this.wallpaper_busy {
                            return;
                        }
                        let mut scene = (this.studio.scene + 1) % crate::studio::SCENES.len();
                        if scene == crate::wallpaper::CUSTOM && this.custom_wallpaper.is_none() {
                            if crate::wallpaper::cache_path().is_file() {
                                this.load_wallpaper(false, win, cx);
                                return;
                            }
                            scene = 0;
                        }
                        this.set_studio_scene(scene, cx);
                    })),
            )
            .child(
                Button::new("studio-custom-background")
                    .small()
                    .label(if self.wallpaper_busy {
                        "正在选择或加载…"
                    } else if opt.scene == crate::wallpaper::CUSTOM {
                        "更换图片…"
                    } else {
                        "自定义背景…"
                    })
                    .on_click(cx.listener(|this, _, win, cx| {
                        this.load_wallpaper(true, win, cx);
                    })),
            );
        bar.into_any_element()
    }
    fn mark_hover(&mut self, id: usize, popup: bool, active: bool, cx: &mut Context<Self>) {
        // GPUI may deliver destination enter before source leave. Only the
        // surface that currently owns the hover may start the close timer.
        if !active && (self.mark_hovered != Some(id) || self.hover_on_popup != popup) {
            return;
        }
        self.hover_serial = self.hover_serial.wrapping_add(1);
        let serial = self.hover_serial;
        if active {
            self.hover_on_popup = popup;
            if self.mark_hovered != Some(id) {
                self.mark_hovered = Some(id);
                cx.notify();
            }
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(330))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.hover_serial == serial {
                    this.mark_hovered = None;
                    cx.notify()
                }
            });
        })
        .detach();
    }
    fn pick_mark(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = self.clip_marks.get(i) {
            // Show the lead-in to a kill without moving its mark or trim range.
            const KILL_LEAD_IN_SEC: f64 = 3.0;
            let ts = m.video_sec;
            let preview_start = if m.kind == "kill" {
                (ts - KILL_LEAD_IN_SEC).max(0.0)
            } else {
                ts
            };
            self.mark_selected = Some(i);
            self.mark_confirm = None;
            self.jump_to_highlight(ts, m.kind != "death", preview_start, window, cx);
            cx.notify();
        }
    }
    fn delete_picked(&mut self, cx: &mut Context<Self>) {
        let (Some(i), Some(clip)) = (self.mark_selected, self.selected_clip.as_ref()) else {
            return;
        };
        if self.mark_confirm != Some(i) {
            self.mark_confirm = Some(i);
            cx.notify();
            return;
        }
        if self.marks_loading || self.snap.active_file.eq_ignore_ascii_case(&clip.path) {
            self.show_toast("录制或读取中，请稍后再试", true, cx);
            return;
        }
        match crate::studio::remove_mark(&clip.path, i, &self.clip_marks) {
            Ok(m) => {
                self.marks_badge_cache.insert(
                    clip.path.clone(),
                    m.iter().filter(|x| x.kind != "death").count(),
                );
                self.clip_marks = m;
                self.mark_confirm = None;
                self.mark_selected = None;
                self.mark_hovered = None;
                self.show_toast("已删除书签，原片未改动", false, cx);
            }
            Err(e) => self.show_toast(e, true, cx),
        }
    }
    fn mark_popup(&self, c: &MarkerCluster, ci: usize, cx: &mut Context<Self>) -> AnyElement {
        let n = c.members.len();
        let mut rows = div()
            .id(("studio-mark-scroll", ci))
            .max_h(px(128.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        for &i in &c.members {
            let m = &self.clip_marks[i];
            let selected = self.mark_selected == Some(i);
            let kind = match m.kind.as_str() {
                "kill" => "击杀",
                "death" => "阵亡",
                "manual" => "手动",
                _ => "击倒",
            };
            rows = rows.child(
                div()
                    .id(("studio-shot", i))
                    .flex_shrink_0()
                    .rounded_md()
                    .px_1p5()
                    .py(px(2.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .bg(if selected {
                        rgba(0x12795bff)
                    } else {
                        rgba(0xffffff0e)
                    })
                    .hover(|s| s.bg(rgb(0x22534c)))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        cx.stop_propagation();
                        this.pick_mark(i, w, cx);
                    }))
                    .child(
                        div()
                            .text_color(rgb(0x80f5ca))
                            .child(format_timecode(m.video_sec)),
                    )
                    .child(
                        div()
                            .truncate()
                            .flex_1()
                            .child(format!("{kind}  {}", m.label)),
                    ),
            );
        }
        div()
            .id(("studio-floating-marks", ci))
            .absolute()
            .bottom(px(28.))
            .left(relative(c.frac))
            .ml(px(if c.frac < 0.25 {
                -14.
            } else if c.frac > 0.75 {
                -194.
            } else {
                -104.
            }))
            .w(px(208.))
            .rounded_lg()
            .border_1()
            .border_color(rgb(0x39796c))
            .bg(rgb(0x0d1d1c))
            .occlude()
            .text_xs()
            .text_color(rgb(0xf0f9f6))
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .on_hover(
                cx.listener(move |this, over: &bool, _, cx| this.mark_hover(ci, true, *over, cx)),
            )
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px_1()
                    .font_semibold()
                    .child(format!("选择镜头 · {n}")),
            )
            .child(rows)
            .into_any_element()
    }
    fn mark_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut d = div()
            .flex()
            .gap_2()
            .items_center()
            .text_xs()
            .px_3()
            .py_1()
            .text_color(rgb(0x9bb5b0));
        if let Some(i) = self.mark_selected.filter(|i| *i < self.clip_marks.len()) {
            let selected = &self.clip_marks[i];
            d = d
                .child(div().max_w(px(320.)).truncate().child(format!(
                    "已选  {}  {}",
                    format_timecode(selected.video_sec),
                    selected.label
                )))
                .child(
                    Button::new("studio-delete")
                        .xsmall()
                        .danger()
                        .label(if self.mark_confirm == Some(i) {
                            "确认删除书签"
                        } else {
                            "删除书签"
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.delete_picked(cx))),
                )
                .child(
                    Button::new("studio-clear")
                        .ghost()
                        .xsmall()
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mark_selected = None;
                            this.mark_confirm = None;
                            cx.notify();
                        })),
                );
        } else {
            d = d.child("点击选择书签   ·   悬停数字查看各镜头");
        }
        if self.studio.mode == 3
            && self
                .selected_clip
                .as_ref()
                .is_some_and(|x| !x.is_clip && x.game_name.to_lowercase().contains("rainbowsix"))
        {
            d = d.child(div().flex_1()).child(
                Button::new("add-down")
                    .xsmall()
                    .label("标记击倒")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.marks_loading {
                            return;
                        }
                        let Some(clip) = this.selected_clip.as_ref() else {
                            return;
                        };
                        let ts = this.playhead_sec;
                        if let Err(e) =
                            r6_rec::append_game_mark(&clip.path, ts, "down", 0, "击倒".into())
                        {
                            this.show_toast(e, true, cx);
                            return;
                        }
                        this.clip_marks.push(HighlightMark {
                            video_sec: ts,
                            round: 0,
                            kind: "down".into(),
                            game_id: String::new(),
                            clock_str: String::new(),
                            label: "击倒".into(),
                        });
                        this.clip_marks
                            .sort_by(|a, b| a.video_sec.total_cmp(&b.video_sec));
                        this.mark_selected = None;
                        this.mark_confirm = None;
                        this.show_toast("已标记击倒，可返回录像库重新剪辑", false, cx);
                    })),
            );
        }
        d.into_any_element()
    }
}
