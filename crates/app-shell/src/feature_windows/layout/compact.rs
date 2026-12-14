//! At high display scales even a maximized window may only have 320–600 DIP
//! of client width. Stack the preview and editor, keeping normal-size text.
//! The last row of each section determines the next section's origin.
use super::{Kind, Layout, STATUS, rect};

impl Layout {
    /// Wrap whole controls, never their labels. Used for both toolbars and actions.
    fn flow(&mut self, left: i32, mut y: i32, items: &[(u16, i32)]) -> i32 {
        let mut x = left;
        for &(id, width) in items {
            if x + width > self.width - left {
                x = left;
                y += 38;
            }
            self.field(id, x, y, width, 32);
            x += 6 + width;
        }
        y + 38
    }

    fn tools(&mut self, items: &[(u16, i32)]) -> i32 {
        let end = self.flow(18, 16, items);
        self.card(8, 8, self.width - 16, end - 6);
        end + 10
    }

    fn actions(&mut self, top: i32, groups: &[&[(u16, i32)]]) {
        let mut y = top;
        for group in groups {
            let w = group.iter().map(|&(_, width)| width + 8).sum::<i32>() - 8;
            self.row(self.width - 12 - w, y, 8, group);
            y += 40;
        }
        self.height = y + 4;
    }

    fn status(&mut self, y: i32) -> i32 {
        self.field(STATUS, 14, y, self.width - 28, 32);
        y + 36
    }

    pub(super) fn compact(kind: Kind, width: i32, height: i32) -> Self {
        let w = width.max(320);
        let mut l = Self {
            width: w,
            height: 0,
            panels: vec![],
            labels: vec![],
            controls: vec![],
            preview: Default::default(),
            secondary: Default::default(),
        };
        let x = 18;
        let inner = w - 2 * x;
        let r = w - x;
        let f = x + 68;
        let fw = r - f;
        match kind {
            Kind::Save => {
                let ph = (height - 596).max(138);
                l.image("图片预览", 8, 8, w - 16, ph);
                let t = ph + 16;
                l.card(8, t, w - 16, 264);
                l.heading("图像设置", x, t + 4, inner, 30);
                let y = t + 34;
                l.note("格式", x, y, 68, 32);
                l.field(601, f, y, fw, 32);
                let y = y + 38;
                l.note("尺寸预设", x, y, 68, 32);
                l.field(610, f, y, fw, 32);
                let y = y + 38;
                l.note("画质", x, y, 68, 32);
                l.field(620, f, y, fw - 146, 32);
                l.row(r - 140, y, 4, &[(602, 46), (603, 43), (604, 43)]);
                let y = y + 38;
                l.note("尺寸 (px)", x, y, 68, 32);
                let dim = (fw - 22) / 2;
                l.field(606, f, y, dim, 32);
                l.note("×", f + dim + 4, y, 16, 32);
                l.field(607, r - dim, y, dim, 32);
                let y = y + 38;
                l.note("缩放", x, y, 68, 32);
                l.field(608, f, y, 68, 32);
                l.note("%", f + 74, y, 18, 32);
                l.field(621, r - 116, y, 116, 32);
                l.row(r - 202, y + 38, 8, &[(609, 94), (605, 100)]);
                let t = t + 272;
                l.card(8, t, w - 16, 226);
                l.heading("保存位置", x, t + 4, inner, 30);
                let y = t + 34;
                l.note("路径书签", x, y, 68, 32);
                l.field(611, f, y, fw, 32);
                let y = y + 38;
                l.note("保存目录", x, y, 68, 32);
                l.field(612, f, y, fw - 72, 32);
                l.field(613, r - 66, y, 66, 32);
                let y = y + 38;
                l.note("文件名", x, y, 68, 32);
                l.field(614, f, y, fw, 32);
                l.field(615, x, y + 38, 114, 32);
                l.row(x, y + 76, 8, &[(616, 132), (617, 134)]);
                let y = l.status(t + 228);
                l.actions(y, &[&[(619, 86), (618, 116)]]);
            }
            Kind::Capture => {
                let b = (height - 56).max(346);
                l.card(8, 8, w - 16, b - 8);
                l.heading("截图范围", x, 10, inner, 32);
                l.note("预设", x, 44, 68, 32);
                l.field(701, f, 44, fw, 32);
                l.row(r - 158, 82, 6, &[(712, 78), (713, 74)]);
                let dim = (fw - 22) / 2;
                for (id, title, y) in [(702, "宽 × 高", 120), (707, "位置 X / Y", 234)] {
                    l.note(title, x, y, 68, 32);
                    l.field(id, f, y, dim, 32);
                    l.field(id + 1, r - dim, y, dim, 32);
                }
                l.note("×", f + dim + 4, 120, 16, 32);
                l.field(704, r - 110, 158, 110, 32);
                l.field(705, x, 158, 126, 32);
                l.field(706, x, 196, 160, 32);
                l.note("留空则跟随鼠标", f, 268, fw, 30);
                l.note("延时截图", x, 304, 68, 32);
                l.field(709, f, 304, fw, 32);
                l.actions(b + 8, &[&[(711, 86), (710, 122)]]);
            }
            Kind::Table => {
                let y = l.tools(&[
                    (301, 70),
                    (302, 70),
                    (303, 70),
                    (304, 70),
                    (305, 96),
                    (306, 96),
                    (307, 76),
                    (308, 76),
                    (309, 58),
                    (310, 58),
                    (311, 98),
                ]);
                l.image("原图", 8, y, w - 16, 138);
                let t = y + 146;
                let y = l.flow(x, t + 10, &[(312, 166), (313, 146)]);
                l.field(315, x, y, inner - 116, 32);
                l.field(316, r - 110, y, 110, 32);
                let b = (height - 128).max(y + 204);
                l.field(317, x, y + 40, inner, b - y - 50);
                l.card(8, t, w - 16, b - t);
                let y = l.status(b + 4);
                if w < 416 {
                    l.actions(y, &[&[(318, 88), (320, 92)], &[(321, 74), (319, 108)]]);
                } else {
                    l.actions(y, &[&[(318, 88), (320, 92), (319, 108), (321, 74)]]);
                }
            }
            Kind::Formula => {
                let y = l.tools(&[
                    (401, 148),
                    (402, 164),
                    (403, 122),
                    (404, 94),
                    (405, 108),
                    (406, 96),
                    (407, 96),
                ]);
                l.image("原图", 8, y, w - 16, 138);
                let t = y + 146;
                l.heading("公式列表", x, t + 4, inner, 30);
                l.field(410, x, t + 36, inner, 84);
                let h = ((height - t - 228) / 3).max(100);
                for (i, title) in ["公式预览", "LaTeX 源码", "复制内容预览"]
                    .into_iter()
                    .enumerate()
                {
                    let y = t + 124 + i as i32 * h;
                    l.heading(title, x, y, inner, 30);
                    let bounds = rect(x, y + 30, inner, h - 34);
                    if i == 0 {
                        l.secondary = bounds;
                    } else {
                        l.controls.push((407 + i as u16, bounds));
                    }
                }
                let b = t + 130 + 3 * h;
                l.card(8, t, w - 16, b - t);
                let y = l.status(b + 4);
                l.actions(y, &[&[(411, 94)]]);
            }
            Kind::Document => {
                let y = l.tools(&[
                    (501, 148),
                    (502, 124),
                    (503, 110),
                    (504, 92),
                    (505, 104),
                    (506, 124),
                    (509, 66),
                    (510, 66),
                ]);
                l.image("原图", 8, y, w - 16, 166);
                let t = y + 174;
                let b = (height - 86).max(t + 236);
                l.card(8, t, w - 16, b - t);
                l.heading("文档内容", x, t + 4, inner, 32);
                l.secondary = rect(x, t + 38, inner, b - t - 48);
                l.controls.push((507, l.secondary));
                let y = l.status(b + 4);
                l.actions(y, &[&[(508, 102)]]);
            }
            Kind::Stitch => {
                let y = l.flow(
                    x,
                    16,
                    &[
                        (806, 82),
                        (813, 58),
                        (814, 84),
                        (818, 50),
                        (819, 50),
                        (807, 54),
                        (801, 94),
                        (815, 122),
                        (816, 108),
                        (805, 108),
                    ],
                );
                l.note("间距", x, y, 36, 32);
                l.field(803, x + 38, y, 58, 32);
                l.note("外边距", x + 114, y, 52, 32);
                l.field(804, x + 166, y, 58, 32);
                let y = y + 38;
                l.note("背景", x, y, 36, 32);
                l.field(802, x + 38, y, 90, 32);
                l.note("自定义色", x + 134, y, 62, 32);
                l.field(817, x + 196, y, inner - 196, 32);
                l.card(8, 8, w - 16, y + 34);
                let t = y + 50;
                l.card(8, t, w - 16, 132);
                l.heading("图片列表", x, t + 4, inner, 32);
                l.field(808, x, t + 38, inner, 84);
                let b = (height - 128).max(t + 356);
                l.image("拼图预览", 8, t + 140, w - 16, b - t - 140);
                let y = l.status(b + 4);
                if w < 416 {
                    l.actions(y, &[&[(812, 76), (811, 76)], &[(810, 102), (809, 108)]]);
                } else {
                    l.actions(y, &[&[(812, 76), (811, 76), (810, 102), (809, 108)]]);
                }
            }
            Kind::Playback => {
                let ph = (height - 606).max(148);
                l.card(8, 8, w - 16, ph);
                l.preview = rect(x, 16, inner, ph - 16);
                let t = ph + 16;
                l.note("时间轴", x, t + 8, 68, 32);
                l.field(930, f, t + 8, fw, 32);
                for (title, id, y) in [("剪辑起点", 905, t + 46), ("剪辑终点", 906, t + 84)]
                {
                    l.note(title, x, y, 68, 32);
                    l.field(id + 26, f, y, fw - 114, 32);
                    l.field(id, r - 108, y, 78, 32);
                    l.note("ms", r - 24, y, 26, 32);
                }
                let y = l.flow(x, t + 122, &[(901, 94), (902, 66), (903, 66), (904, 88)]);
                l.note("导出格式", x, y, 68, 32);
                l.field(907, f, y, fw, 32);
                l.note("进度条", x, y + 38, 68, 32);
                l.field(915, f, y + 38, fw, 32);
                let y = y + 76;
                l.note("裁剪 X / Y / 宽 / 高", x, y, 134, 32);
                l.row(r - 130, y, 6, &[(925, 62), (924, 62)]);
                let dim = (inner - 18) / 4;
                l.row(
                    x,
                    y + 38,
                    6,
                    &[(920, dim), (921, dim), (922, dim), (923, dim)],
                );
                for (left, id, title) in [(y + 76, 908, "系统音 %"), (y + 114, 910, "麦克风 %")]
                {
                    l.note(title, x, left, 68, 32);
                    l.field(id, f, left, 58, 32);
                    l.field(id + 1, f + 68, left, 74, 32);
                }
                let b = l.flow(x, y + 152, &[(912, 130), (913, 102), (914, 214)]) + 4;
                l.card(8, t, w - 16, b - t);
                let y = l.status(b + 4);
                l.actions(y, &[&[(917, 64), (918, 114), (916, 96)]]);
            }
            Kind::Rename(_) => unreachable!(),
        }
        l.height = l.height.max(height);
        l
    }
}
