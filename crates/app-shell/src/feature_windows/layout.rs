//! Window geometry in 96-DPI units. The same rectangles drive native child placement,
//! preview rendering, invalidation, inline editing and canvas hit testing.
use windows::Win32::Foundation::RECT;

mod compact;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Table,
    Formula,
    Document,
    Save,
    Capture,
    Stitch,
    Playback,
    Rename(windows::Win32::Foundation::HWND),
}

pub(super) const STATUS: u16 = 1001;

impl Kind {
    pub fn ideal(self) -> (i32, i32) {
        match self {
            Self::Rename(_) => (424, 174),
            Self::Capture => (552, 358),
            Self::Save => (984, 540),
            Self::Playback => (1060, 688),
            Self::Stitch => (1060, 632),
            _ => (1040, 616),
        }
    }

    fn wide_minimum(self, width: i32) -> (i32, i32) {
        match self {
            Self::Save => (480, if width < 676 { 548 } else { 428 }),
            Self::Rename(_) => (320, 166),
            Self::Capture => (462, 300),
            Self::Table => (648, 374),
            Self::Formula => (660, 414),
            Self::Document => (554, 328),
            Self::Stitch => (644, 400),
            Self::Playback => (648, if width < 904 { 462 } else { 416 }),
        }
    }

    pub fn minimum(self, width: i32) -> (i32, i32) {
        let (mw, mh) = self.wide_minimum(width);
        if width.max(320) < mw {
            let layout = Layout::compact(self, width, 0);
            (320, layout.height)
        } else {
            (mw, mh)
        }
    }

    pub fn primary(self) -> u16 {
        match self {
            Self::Rename(_) => 7102,
            Self::Save => 618,
            Self::Capture => 710,
            Self::Table => 319,
            Self::Formula => 404,
            Self::Document => 508,
            Self::Stitch => 809,
            Self::Playback => 916,
        }
    }
}

pub(super) fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

#[derive(Debug)]
pub(super) struct Layout {
    pub width: i32,
    pub height: i32,
    pub panels: Vec<RECT>,
    pub labels: Vec<(RECT, &'static str, bool)>,
    pub controls: Vec<(u16, RECT)>,
    pub preview: RECT,
    pub secondary: RECT,
}

impl Layout {
    pub fn new(kind: Kind, width: i32, height: i32) -> Self {
        let (min_w, min_h) = kind.wide_minimum(width);
        if width.max(320) < min_w {
            return Self::compact(kind, width, height);
        }
        let w = width.max(min_w);
        let h = height.max(min_h);
        let mut l = Self {
            width: w,
            height: h,
            panels: vec![],
            labels: vec![],
            controls: vec![],
            preview: RECT::default(),
            secondary: RECT::default(),
        };
        match kind {
            Kind::Save => l.save(w, h),
            Kind::Capture => l.capture(w, h),
            Kind::Rename(_) => {
                l.card(12, 12, w - 24, 94);
                l.note("贴图标题，留空可隐藏标题栏", 28, 18, w - 56, 30);
                l.field(7101, 28, 54, w - 56, 34);
                l.row(w - 212, h - 48, 10, &[(7103, 86), (7102, 100)]);
            }
            Kind::Table => l.table(w, h),
            Kind::Formula => l.formula(w, h),
            Kind::Document => l.document(w, h),
            Kind::Stitch => l.stitch(w, h),
            Kind::Playback => l.playback(w, h),
        }
        l
    }

    fn field(&mut self, id: u16, x: i32, y: i32, w: i32, h: i32) {
        self.controls.push((id, rect(x, y, w, h)));
    }
    fn note(&mut self, text: &'static str, x: i32, y: i32, w: i32, h: i32) {
        self.labels.push((rect(x, y, w, h), text, false));
    }
    fn heading(&mut self, text: &'static str, x: i32, y: i32, w: i32, h: i32) {
        self.labels.push((rect(x, y, w, h), text, true));
    }
    fn card(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.panels.push(rect(x, y, w, h));
    }
    fn row(&mut self, x: i32, y: i32, gap: i32, items: &[(u16, i32)]) {
        let mut left = x;
        for &(id, w) in items {
            self.field(id, left, y, w, 32);
            left += w + gap;
        }
    }
    fn footer(&mut self, items: &[(u16, i32)]) {
        let mut x = self.width - 16;
        let y = self.height - 50;
        for &(id, w) in items.iter().rev() {
            x -= w;
            self.field(id, x, y, w, 36);
            x -= 10;
        }
        self.field(STATUS, 18, y, x - 24, 36);
    }
    fn image(&mut self, title: &'static str, x: i32, y: i32, w: i32, h: i32) {
        self.card(x, y, w, h);
        self.heading(title, x + 14, y + 4, w - 28, 34);
        self.preview = rect(x + 10, y + 40, w - 20, h - 50);
    }

    fn save(&mut self, w: i32, h: i32) {
        let stack = w < 676;
        let compact = h - if stack { 120 } else { 0 } < 490;
        let p = if compact { 10 } else { 16 };
        let b = h - 62;
        let right = w - p;
        let panel_w = if stack {
            w - 2 * p
        } else {
            (w * 52 / 100).clamp(456, 576)
        };
        let start = right - panel_w;
        let top = if stack { p + 120 } else { p };
        if stack {
            self.image("图片预览", p, p, panel_w, 110);
        } else {
            self.image("图片预览", p, p, start - 2 * p, b - p);
        }
        let gap = if compact { 8 } else { 12 };
        let split = (top + b - gap) / 2;
        self.card(start, top, panel_w, split - top);
        self.card(start, split + gap, panel_w, b - split - gap);
        let x = start + 16;
        let end = right - 16;
        let label = 70;
        let f = x + label;
        let fw = end - f;
        let head = if compact { 30 } else { 40 };
        let step = (split - top - head - 4) / 4;
        let bh = (step - 4).clamp(28, 34);
        let y = top + head;
        self.heading("图像设置", x, top + 2, end - x, head - 4);
        self.note("格式", x, y, label, bh);
        self.field(601, f, y, 104, bh);
        self.note("尺寸预设", f + 120, y, 64, bh);
        self.field(610, f + 188, y, fw - 188, bh);
        let y = y + step;
        self.note("画质", x, y, label, bh);
        self.field(620, f, y, fw - 172, bh);
        self.field(602, end - 164, y, 54, bh);
        self.field(603, end - 102, y, 48, bh);
        self.field(604, end - 48, y, 48, bh);
        let y = y + step;
        self.note("尺寸 (px)", x, y, label, bh);
        let dim = (fw - 156) / 2;
        self.field(606, f, y, dim, bh);
        self.note("×", f + dim + 5, y, 16, bh);
        self.field(607, f + dim + 22, y, dim, bh);
        self.note("缩放", end - 120, y, 36, bh);
        self.field(608, end - 78, y, 56, bh);
        self.note("%", end - 17, y, 20, bh);
        let y = y + step;
        self.field(621, f, y, 126, bh);
        self.field(609, end - 202, y, 94, bh);
        self.field(605, end - 100, y, 100, bh);
        let y = split + gap;
        self.heading("保存位置", x, y + 2, end - x, head - 4);
        let y = y + head;
        self.note("路径书签", x, y, label, bh);
        self.field(611, f, y, fw, bh);
        self.note("保存目录", x, y + step, label, bh);
        self.field(612, f, y + step, fw - 80, bh);
        self.field(613, end - 72, y + step, 72, bh);
        self.note("文件名", x, y + 2 * step, label, bh);
        self.field(614, f, y + 2 * step, fw, bh);
        let y = y + 3 * step;
        self.field(615, x, y, 112, bh);
        self.field(616, x + (end - x - 130) / 2 - 6, y, 130, bh);
        self.field(617, end - 132, y, 132, bh);
        self.footer(&[(619, 86), (618, 116)]);
    }

    fn capture(&mut self, w: i32, h: i32) {
        let x = 28;
        let f = 116;
        let r = w - x;
        let step = (h - 118) / 5;
        let y = 48;
        self.card(12, 12, w - 24, h - 76);
        self.heading("截图范围", x, 14, 180, 32);
        self.note("预设", x, y, 80, 32);
        self.field(701, f, y, r - f - 164, 32);
        self.row(r - 156, y, 6, &[(712, 78), (713, 72)]);
        let y = y + step;
        self.note("宽 × 高 (px)", x, y, 88, 32);
        let dim = (r - f - 152) / 2;
        self.field(702, f, y, dim, 32);
        self.note("×", f + dim + 5, y, 16, 32);
        self.field(703, f + dim + 22, y, dim, 32);
        self.field(704, r - 120, y, 120, 32);
        let y = y + step;
        self.row(f, y, 10, &[(705, 130), (706, 148)]);
        let y = y + step;
        self.note("位置 X / Y", x, y, 80, 32);
        self.field(707, f, y, dim, 32);
        self.field(708, f + dim + 22, y, dim, 32);
        self.note("留空则跟随鼠标", r - 118, y, 118, 32);
        let y = y + step;
        self.note("延时截图", x, y, 80, 32);
        self.field(709, f, y, r - f, 32);
        self.row(w - 234, h - 48, 10, &[(711, 86), (710, 122)]);
    }

    fn table(&mut self, w: i32, h: i32) {
        let wrap = w < 934;
        let end = if wrap { 100 } else { 60 };
        self.card(12, 12, w - 24, end - 12);
        self.row(
            22,
            20,
            6,
            &[
                (301, 70),
                (302, 70),
                (303, 70),
                (304, 70),
                (305, 96),
                (306, 96),
            ],
        );
        let (x, y) = if wrap { (22, 60) } else { (536, 20) };
        self.row(
            x,
            y,
            6,
            &[(307, 76), (308, 76), (309, 58), (310, 58), (311, 98)],
        );
        let y = end + 10;
        let b = h - 62;
        let x = (w * 36 / 100).min(w - 414);
        self.image("原图", 12, y, x - 22, b - y);
        self.card(x, y, w - 12 - x, b - y);
        let f = x + 12;
        let r = w - 24;
        self.row(f, y + 12, 8, &[(312, 166), (313, 146)]);
        if r - f > 506 {
            self.note("双击单元格可直接编辑", f + 332, y + 12, r - f - 332, 32);
        }
        self.field(315, f, y + 52, r - f - 118, 32);
        self.field(316, r - 110, y + 52, 110, 32);
        self.field(317, f, y + 96, r - f, b - y - 108);
        self.footer(&[(318, 88), (320, 92), (319, 108), (321, 74)]);
    }

    fn formula(&mut self, w: i32, h: i32) {
        let wrap = w < 942;
        let y = if wrap { 110 } else { 70 };
        self.card(12, 12, w - 24, y - 22);
        self.row(22, 20, 8, &[(401, 148), (402, 164), (403, 122)]);
        self.row(
            if wrap { 22 } else { 482 },
            y - 50,
            8,
            &[(404, 94), (405, 108), (406, 96), (407, 96)],
        );
        let b = h - 62;
        let x = (w * 30 / 100).min(w - 468);
        let end = w - (w / 5).max(152);
        self.image("原图", 12, y, x - 22, b - y);
        self.card(x, y, end - x - 10, b - y);
        let f = x + 12;
        let cw = end - f - 22;
        let section = (b - y - 12) / 3;
        self.heading("公式预览", f, y, cw, 32);
        self.secondary = rect(f, y + 32, cw, section - 34);
        self.heading("LaTeX 源码", f, y + section, cw, 32);
        self.field(408, f, y + section + 32, cw, section - 34);
        self.heading("复制内容预览", f, y + 2 * section, cw, 32);
        self.field(409, f, y + 2 * section + 32, cw, section - 32);
        self.card(end, y, w - end - 12, b - y);
        self.heading("公式列表", end + 12, y, w - end - 36, 32);
        self.field(410, end + 10, y + 32, w - end - 32, b - y - 44);
        self.footer(&[(411, 94)]);
    }

    fn document(&mut self, w: i32, h: i32) {
        let wrap = w < 920;
        let y = if wrap { 110 } else { 70 };
        self.card(12, 12, w - 24, y - 22);
        self.row(22, 20, 8, &[(501, 148), (502, 124), (503, 110), (504, 92)]);
        self.row(
            if wrap { 22 } else { 528 },
            y - 50,
            8,
            &[(505, 104), (506, 124), (509, 66), (510, 66)],
        );
        let x = w * 45 / 100;
        let b = h - 62;
        self.image("原图", 12, y, x - 22, b - y);
        self.card(x, y, w - x - 12, b - y);
        self.heading("文档内容", x + 14, y + 4, w - x - 40, 34);
        self.secondary = rect(x + 12, y + 40, w - x - 36, b - y - 52);
        self.controls.push((507, self.secondary));
        self.footer(&[(508, 102)]);
    }

    fn stitch(&mut self, w: i32, h: i32) {
        let wrap = w < 956;
        let y = if wrap { 150 } else { 110 };
        self.card(12, 12, w - 24, y - 22);
        self.row(
            22,
            20,
            6,
            &[
                (806, 82),
                (813, 58),
                (814, 84),
                (818, 50),
                (819, 50),
                (807, 54),
            ],
        );
        let x = if wrap { 22 } else { 442 };
        let top = y - 90;
        self.row(x, top, 8, &[(801, 94), (815, 122), (816, 108), (805, 108)]);
        self.note("间距", 22, y - 50, 36, 32);
        self.field(803, 62, y - 50, 58, 32);
        self.note("外边距", 132, y - 50, 52, 32);
        self.field(804, 184, y - 50, 58, 32);
        self.note("背景", 254, y - 50, 38, 32);
        self.field(802, 294, y - 50, 116, 32);
        self.note("自定义色", 426, y - 50, 66, 32);
        self.field(817, 494, y - 50, 110, 32);
        if w >= 930 {
            self.note("自由模式下拖动图片，滚轮缩放", 628, y - 50, w - 654, 32);
        }
        let x = (w / 4).clamp(180, 320);
        let b = h - 62;
        self.card(12, y, x - 22, b - y);
        self.heading("图片列表", 24, y + 4, x - 46, 34);
        self.field(808, 22, y + 40, x - 42, b - y - 50);
        self.image("拼图预览", x, y, w - x - 12, b - y);
        self.footer(&[(812, 76), (811, 76), (810, 102), (809, 108)]);
    }

    fn playback(&mut self, w: i32, h: i32) {
        let narrow = w < 904;
        let b = h - 62;
        let y = b - if narrow { 266 } else { 226 };
        self.card(12, 12, w - 24, y - 22);
        self.preview = rect(20, 20, w - 40, y - 38);
        self.card(12, y, w - 24, b - y);
        let x = 24;
        let r = w - 24;
        let y = y + 9;
        self.note("时间轴", x, y, 62, 30);
        self.field(930, x + 66, y, r - x - 66, 30);
        let y = y + 32;
        for (left, right, slider, edit, title) in [
            (x, w / 2 - 10, 931, 905, "剪辑起点"),
            (w / 2 + 10, r, 932, 906, "剪辑终点"),
        ] {
            self.note(title, left, y, 64, 30);
            self.field(slider, left + 66, y, right - left - 182, 30);
            self.field(edit, right - 106, y, 78, 30);
            self.note("ms", right - 24, y, 28, 30);
        }
        let y = y + 38;
        self.row(x, y, 6, &[(901, 94), (902, 66), (903, 66)]);
        self.field(904, 272, y, 88, 32);
        if !narrow {
            self.note("导出格式", 378, y, 68, 32);
        }
        let f = if narrow { 372 } else { 448 };
        self.field(907, f, y, 102, 32);
        if !narrow {
            self.note("进度条", f + 118, y, 56, 32);
        }
        self.field(915, f + if narrow { 110 } else { 174 }, y, 134, 32);
        let y = y + 40;
        self.note("裁剪 X / Y / 宽 / 高", x, y, 126, 32);
        self.row(
            152,
            y,
            5,
            &[
                (920, 48),
                (921, 48),
                (922, 48),
                (923, 48),
                (925, 58),
                (924, 58),
            ],
        );
        let ax = if narrow { x } else { 506 };
        let ay = if narrow { y + 40 } else { y };
        for (left, id, chk, name) in [(ax, 908, 909, "系统音 %"), (ax + 188, 910, 911, "麦克风 %")]
        {
            self.note(name, left, ay, 66, 32);
            self.field(id, left + 68, ay, 50, 32);
            self.field(chk, left + 126, ay, 58, 32);
        }
        self.row(x, ay + 40, 12, &[(912, 130), (913, 102), (914, 214)]);
        self.footer(&[(917, 78), (918, 120), (916, 108)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HWND;

    #[test]
    fn responsive_controls_and_labels_never_overlap() {
        for kind in [
            Kind::Save,
            Kind::Capture,
            Kind::Table,
            Kind::Formula,
            Kind::Document,
            Kind::Stitch,
            Kind::Playback,
            Kind::Rename(HWND::default()),
        ] {
            for width in (320..=675).chain([
                676, 800, 903, 904, 919, 920, 933, 934, 941, 942, 955, 956, 1000, 1120, 1366, 1920,
            ]) {
                for height in [220, 332, 428, 489, 490, 540, 610, 768, 1100] {
                    let l = Layout::new(kind, width, height);
                    assert_eq!(l.width, width);
                    assert_eq!(
                        l.height,
                        height.max(kind.minimum(width).1),
                        "{kind:?} {width}×{height}"
                    );
                    let mut boxes: Vec<_> = l
                        .controls
                        .iter()
                        .map(|&(id, r)| (id.to_string(), r))
                        .collect();
                    boxes.extend(l.labels.iter().map(|&(r, s, _)| (s.into(), r)));
                    if l.preview.right > 0 {
                        boxes.push(("preview".into(), l.preview));
                    }
                    if kind == Kind::Formula {
                        boxes.push(("formula".into(), l.secondary));
                    }
                    let valid = |r: &RECT| {
                        r.left >= 0
                            && r.top >= 0
                            && r.right <= l.width
                            && r.bottom <= l.height
                            && r.left < r.right
                            && r.top < r.bottom
                    };
                    assert!(l.panels.iter().all(valid), "{kind:?} {width}×{height}");
                    for (i, (a, r)) in boxes.iter().enumerate() {
                        assert!(valid(r), "{kind:?} {width}×{height} {a} {r:?}");
                        for (b, s) in &boxes[..i] {
                            assert!(
                                r.left >= s.right
                                    || r.right <= s.left
                                    || r.top >= s.bottom
                                    || r.bottom <= s.top,
                                "{kind:?} {width}×{height}: {a} {r:?} overlaps {b} {s:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}
