//! 内置终端：alacritty_terminal（Zed 同款内核）负责 PTY 和终端状态机，这里只做按键翻译和绘制。
use crate::theme::{ActiveTheme, MONO_FONT};
use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty::{self, Options as PtyOptions};
use alacritty_terminal::vte::ansi::{Color as AColor, NamedColor, Rgb};
use gpui::{prelude::*, *};
use std::sync::Arc;

/// 鼠标选区的类型：单击拖选字符，双击选词，三击选整行（alacritty 的 Simple / Semantic / Lines）
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SelKind { Chars, Word, Line }

pub fn sel_kind(click_count: usize) -> SelKind {
    match click_count { 0 | 1 => SelKind::Chars, 2 => SelKind::Word, _ => SelKind::Line }
}

/// 像素位置 → (列, 行, 落在格子的右半边)。超出终端区域时夹到边缘格：
/// 拖到最左 / 最上是 0 列 0 行的左半边，拖到最右 / 最下是最后一格的右半边——这样拖过头也能选到行尾 / 末行。
pub fn cell_at(x: f32, y: f32, origin_x: f32, origin_y: f32, cw: f32, ch: f32, cols: usize, lines: usize) -> (usize, usize, bool) {
    let (cols, lines) = (cols.max(1), lines.max(1));
    let (fx, fy) = ((x - origin_x) / cw.max(1.0), (y - origin_y) / ch.max(1.0));
    let (col, right) = if fx < 0.0 { (0, false) } else if fx >= cols as f32 { (cols - 1, true) } else { (fx.floor() as usize, fx.fract() >= 0.5) };
    let line = if fy < 0.0 { 0 } else { (fy.floor() as usize).min(lines - 1) };
    (col, line, right)
}

#[derive(Clone)]
struct Proxy(async_channel::Sender<TermEvent>);

impl EventListener for Proxy {
    fn send_event(&self, e: TermEvent) { let _ = self.0.try_send(e); }
}

struct Size { cols: usize, lines: usize }

impl Dimensions for Size {
    fn total_lines(&self) -> usize { self.lines }
    fn screen_lines(&self) -> usize { self.lines }
    fn columns(&self) -> usize { self.cols }
}

pub struct TerminalView {
    pub focus: FocusHandle,
    term: Arc<FairMutex<Term<Proxy>>>,
    tx: Option<EventLoopSender>,
    cols: usize,
    lines: usize,
    cell_w: f32,
    cell_h: f32,
    /// 上次绘制时终端区域的左上角（鼠标位置换算成格子用）
    origin: Point<Pixels>,
    /// 正在用鼠标拖选
    dragging: bool,
    pub exited: bool,
    pub error: Option<String>,
}

impl TerminalView {
    pub fn new(cwd: &str, cx: &mut Context<Self>) -> Self {
        let (ev_tx, ev_rx) = async_channel::unbounded();
        let proxy = Proxy(ev_tx);
        let (cols, lines) = (100usize, 14usize);
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &Size { cols, lines }, proxy.clone())));
        let started: Result<EventLoopSender, String> = (|| {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
            let mut env = std::collections::HashMap::new();
            env.insert("TERM".to_string(), "xterm-256color".to_string());
            env.insert("COLORTERM".to_string(), "truecolor".to_string());
            let opts = PtyOptions { shell: Some(tty::Shell::new(shell, vec!["-l".into()])), working_directory: Some(cwd.into()), drain_on_exit: false, env };
            let ws = WindowSize { num_lines: lines as u16, num_cols: cols as u16, cell_width: 8, cell_height: 16 };
            let pty = tty::new(&opts, ws, 0).map_err(|e| e.to_string())?;
            let ev_loop = EventLoop::new(term.clone(), proxy, pty, false, false).map_err(|e| e.to_string())?;
            let tx = ev_loop.channel();
            ev_loop.spawn();
            Ok(tx)
        })();
        let tx = started.as_ref().ok().cloned();
        if let Some(tx2) = tx.clone() {
            cx.spawn(async move |this, cx| {
                while let Ok(ev) = ev_rx.recv().await {
                    match ev {
                        TermEvent::PtyWrite(s) => { let _ = tx2.send(Msg::Input(s.into_bytes().into())); }
                        TermEvent::Exit | TermEvent::ChildExit(_) => { let _ = this.update(cx, |t, cx| { t.exited = true; cx.notify(); }); }
                        TermEvent::Wakeup => { if this.update(cx, |_, cx| cx.notify()).is_err() { break; } }
                        _ => {}
                    }
                }
            }).detach();
        }
        Self { focus: cx.focus_handle(), term, tx, cols, lines, cell_w: 8.0, cell_h: 17.0, origin: point(px(0.), px(0.)), dragging: false, exited: started.is_err(), error: started.err() }
    }

    fn write(&self, bytes: Vec<u8>) { if let Some(tx) = &self.tx { let _ = tx.send(Msg::Input(bytes.into())); } }

    fn resize_to(&mut self, w: f32, h: f32) {
        if self.cell_w < 1.0 || self.cell_h < 1.0 { return; }
        let cols = ((w / self.cell_w) as usize).max(10);
        let lines = ((h / self.cell_h) as usize).max(3);
        if cols != self.cols || lines != self.lines {
            self.cols = cols;
            self.lines = lines;
            self.term.lock().resize(Size { cols, lines });
            if let Some(tx) = &self.tx { let _ = tx.send(Msg::Resize(WindowSize { num_lines: lines as u16, num_cols: cols as u16, cell_width: self.cell_w as u16, cell_height: self.cell_h as u16 })); }
        }
    }

    /// 窗口内的鼠标位置 → 终端网格坐标（考虑向上翻看历史时的偏移）
    fn grid_point(&self, pos: Point<Pixels>) -> (GridPoint, Side) {
        let (col, line, right) = cell_at(f32::from(pos.x), f32::from(pos.y), f32::from(self.origin.x), f32::from(self.origin.y), self.cell_w, self.cell_h, self.cols, self.lines);
        let off = self.term.lock().grid().display_offset() as i32;
        (GridPoint::new(Line(line as i32 - off), Column(col)), if right { Side::Right } else { Side::Left })
    }

    pub fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let m = &k.modifiers;
        if m.platform {
            match k.key.as_str() {
                "v" => { if let Some(t) = cx.read_from_clipboard().and_then(|i| i.text()) { self.write(t.replace("\r\n", "\n").replace('\n', "\r").into_bytes()); } }
                "c" => { if let Some(s) = self.term.lock().selection_to_string() { cx.write_to_clipboard(ClipboardItem::new_string(s)); } }
                "k" => self.write(b"\x0c".to_vec()),
                _ => { cx.propagate(); return; }
            }
            return;
        }
        let app_cursor = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        let arrow = |c: char| -> Vec<u8> { if app_cursor { format!("\x1bO{c}").into_bytes() } else { format!("\x1b[{c}").into_bytes() } };
        let bytes: Option<Vec<u8>> = match k.key.as_str() {
            "enter" => Some(b"\r".to_vec()),
            "backspace" => Some(if m.alt { b"\x1b\x7f".to_vec() } else { b"\x7f".to_vec() }),
            "tab" => Some(if m.shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() }),
            "escape" => Some(b"\x1b".to_vec()),
            "up" => Some(arrow('A')),
            "down" => Some(arrow('B')),
            "right" => Some(if m.alt { b"\x1bf".to_vec() } else { arrow('C') }),
            "left" => Some(if m.alt { b"\x1bb".to_vec() } else { arrow('D') }),
            "home" => Some(b"\x1b[H".to_vec()),
            "end" => Some(b"\x1b[F".to_vec()),
            "pageup" => Some(b"\x1b[5~".to_vec()),
            "pagedown" => Some(b"\x1b[6~".to_vec()),
            "delete" => Some(b"\x1b[3~".to_vec()),
            key if m.control && key.len() == 1 => {
                let c = key.as_bytes()[0];
                if c.is_ascii_lowercase() { Some(vec![c - b'a' + 1]) } else { None }
            }
            _ => k.key_char.as_ref().map(|s| { let mut v = s.clone().into_bytes(); if m.alt { v.insert(0, 0x1b); } v }),
        };
        if let Some(b) = bytes { self.write(b); self.term.lock().scroll_display(Scroll::Bottom); cx.notify(); }
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus.clone() }
}

fn ansi(theme: &crate::theme::Theme, c: AColor, is_fg: bool) -> Hsla {
    let named = |n: NamedColor| -> Hsla {
        let dark = theme.dark;
        let hex = |d: u32, l: u32| -> Hsla { rgb(if dark { d } else { l }).into() };
        match n {
            NamedColor::Black | NamedColor::DimBlack => hex(0x2a2a2e, 0x1e1d1b),
            NamedColor::Red | NamedColor::DimRed => hex(0xf27a82, 0xcc3a45),
            NamedColor::Green | NamedColor::DimGreen => hex(0x7fd08d, 0x2f8a43),
            NamedColor::Yellow | NamedColor::DimYellow => hex(0xe6c27a, 0xa87a14),
            NamedColor::Blue | NamedColor::DimBlue => hex(0x82b6f2, 0x1f5fbf),
            NamedColor::Magenta | NamedColor::DimMagenta => hex(0xc7a9f2, 0x7c3aed),
            NamedColor::Cyan | NamedColor::DimCyan => hex(0x6fd3c9, 0x0f766e),
            NamedColor::White | NamedColor::DimWhite => hex(0xd8d6d2, 0x6d6b67),
            NamedColor::BrightBlack => hex(0x6c6b68, 0x8a8883),
            NamedColor::BrightRed => hex(0xff9aa0, 0xe0525c),
            NamedColor::BrightGreen => hex(0xa0e3ab, 0x3fa656),
            NamedColor::BrightYellow => hex(0xf2d595, 0xc29220),
            NamedColor::BrightBlue => hex(0xa3c9f7, 0x3a7ad6),
            NamedColor::BrightMagenta => hex(0xdac4f7, 0x9559f0),
            NamedColor::BrightCyan => hex(0x92e3da, 0x1b9187),
            NamedColor::BrightWhite => hex(0xffffff, 0x1e1d1b),
            NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::DimForeground => theme.text,
            NamedColor::Background => theme.bg,
            NamedColor::Cursor => theme.accent,
        }
    };
    match c {
        AColor::Named(n) => named(n),
        AColor::Spec(Rgb { r, g, b }) => rgb(((r as u32) << 16) | ((g as u32) << 8) | b as u32).into(),
        AColor::Indexed(i) => {
            let i = i as usize;
            if i < 16 {
                const N: [NamedColor; 16] = [NamedColor::Black, NamedColor::Red, NamedColor::Green, NamedColor::Yellow, NamedColor::Blue, NamedColor::Magenta, NamedColor::Cyan, NamedColor::White, NamedColor::BrightBlack, NamedColor::BrightRed, NamedColor::BrightGreen, NamedColor::BrightYellow, NamedColor::BrightBlue, NamedColor::BrightMagenta, NamedColor::BrightCyan, NamedColor::BrightWhite];
                named(N[i])
            } else if i < 232 {
                let v = i - 16;
                let lv = |n: usize| -> u32 { if n == 0 { 0 } else { 55 + 40 * n as u32 } };
                rgb((lv(v / 36) << 16) | (lv((v / 6) % 6) << 8) | lv(v % 6)).into()
            } else {
                let g = 8 + 10 * (i as u32 - 232);
                rgb((g << 16) | (g << 8) | g).into()
            }
        }
    }
    .pipe(|c| if is_fg { c } else { c })
}

trait Pipe: Sized { fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R { f(self) } }
impl<T> Pipe for T {}

impl Render for TerminalView {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let entity = cx.entity();
        let entity2 = entity.clone();
        div().id("terminal").size_full().bg(t.bg).pl(px(14.)).pt(px(2.)).key_context("Terminal").track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_key(ev, cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                window.focus(&this.focus);
                // 按下就开始新选区（单击 + 拖动选字符，双击选词，三击选行）；单击没拖动的是空选区，等于清掉旧选区
                let (p, side) = this.grid_point(ev.position);
                let ty = match sel_kind(ev.click_count) { SelKind::Chars => SelectionType::Simple, SelKind::Word => SelectionType::Semantic, SelKind::Line => SelectionType::Lines };
                this.term.lock().selection = Some(Selection::new(ty, p, side));
                this.dragging = true;
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if !this.dragging || ev.pressed_button != Some(MouseButton::Left) { return; }
                let (p, side) = this.grid_point(ev.position);
                if let Some(sel) = this.term.lock().selection.as_mut() { sel.update(p, side); }
                cx.notify();
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| { this.dragging = false; cx.notify(); }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| { this.dragging = false; cx.notify(); }))
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                let d = ev.delta.pixel_delta(px(this.cell_h));
                let lines = (f32::from(d.y) / this.cell_h).round() as i32;
                if lines != 0 { this.term.lock().scroll_display(Scroll::Delta(lines)); cx.notify(); }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        // 度量字符格尺寸，并按可用区域调整终端行列数
                        let f = font(MONO_FONT);
                        let run = TextRun { len: 1, font: f, color: hsla(0., 0., 1., 1.), background_color: None, underline: None, strikethrough: None };
                        let sh = window.text_system().shape_line("M".into(), px(12.5), &[run], None);
                        let (cw, ch) = (f32::from(sh.width), 17.0);
                        entity.update(cx, |t, _| { t.cell_w = cw; t.cell_h = ch; t.origin = bounds.origin; t.resize_to(f32::from(bounds.size.width) - 14.0, f32::from(bounds.size.height) - 2.0); });
                        bounds
                    },
                    move |bounds, _, window, cx| {
                        let theme = cx.theme().clone();
                        let focused = entity2.read(cx).focus.is_focused(window);
                        let (cw, ch) = { let t = entity2.read(cx); (t.cell_w, t.cell_h) };
                        let term = entity2.read(cx).term.clone();
                        let term = term.lock();
                        let content = term.renderable_content();
                        let offset = content.display_offset as i32;
                        let origin = bounds.origin;
                        // 逐行收集单元格
                        let mut rows: std::collections::BTreeMap<i32, Vec<(usize, char, Hsla, Hsla, Flags)>> = Default::default();
                        for c in content.display_iter {
                            let line = c.point.line.0 + offset;
                            if line < 0 { continue; }
                            let cell = c.cell;
                            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) { continue; }
                            let (mut fg, mut bg) = (ansi(&theme, cell.fg, true), ansi(&theme, cell.bg, false));
                            if cell.flags.contains(Flags::INVERSE) { std::mem::swap(&mut fg, &mut bg); }
                            if cell.flags.contains(Flags::DIM) { fg = fg.opacity(0.6); }
                            rows.entry(line).or_default().push((c.point.column.0, cell.c, fg, bg, cell.flags));
                        }
                        let cursor = content.cursor;
                        let sel = content.selection;
                        let f = font(MONO_FONT);
                        for (line, cells) in rows {
                            let y = origin.y + px(line as f32 * ch);
                            // 背景（与主题底色不同的才画）
                            let mut i = 0;
                            while i < cells.len() {
                                let bg = cells[i].3;
                                let mut j = i;
                                while j + 1 < cells.len() && cells[j + 1].3 == bg && cells[j + 1].0 == cells[j].0 + 1 { j += 1; }
                                if bg != theme.bg && bg.a > 0.0 {
                                    let w = (cells[j].0 - cells[i].0 + 1) as f32 * cw;
                                    window.paint_quad(fill(Bounds::new(point(origin.x + px(cells[i].0 as f32 * cw), y), size(px(w), px(ch))), bg));
                                }
                                i = j + 1;
                            }
                            // 选区
                            if let Some(s) = sel {
                                let l = line - offset;
                                if l >= s.start.line.0 && l <= s.end.line.0 {
                                    let from = if l == s.start.line.0 { s.start.column.0 } else { 0 };
                                    let to = if l == s.end.line.0 { s.end.column.0 + 1 } else { 10_000 };
                                    let to = to.min(cells.last().map(|c| c.0 + 1).unwrap_or(0));
                                    if to > from { window.paint_quad(fill(Bounds::new(point(origin.x + px(from as f32 * cw), y), size(px((to - from) as f32 * cw), px(ch))), theme.selection)); }
                                }
                            }
                            // 文本：相邻同色字符合并成一段排版，段首按列位置定位，避免累积偏差
                            let mut i = 0;
                            while i < cells.len() {
                                let (col, c0, fg, _, fl) = cells[i];
                                if c0 == ' ' || fl.contains(Flags::HIDDEN) { i += 1; continue; }
                                let mut text = String::new();
                                let mut j = i;
                                while j < cells.len() && cells[j].2 == fg && cells[j].4.intersects(Flags::BOLD) == fl.intersects(Flags::BOLD) && cells[j].0 == col + (j - i) && cells[j].1 != ' ' && !cells[j].4.contains(Flags::WIDE_CHAR) || j == i {
                                    text.push(cells[j].1);
                                    j += 1;
                                    if j >= cells.len() { break; }
                                    if cells[j - 1].4.contains(Flags::WIDE_CHAR) { break; }
                                }
                                let mut font = f.clone();
                                if fl.intersects(Flags::BOLD) { font.weight = FontWeight::BOLD; }
                                if fl.intersects(Flags::ITALIC) { font.style = FontStyle::Italic; }
                                let run = TextRun { len: text.len(), font, color: fg, background_color: None, underline: fl.intersects(Flags::ALL_UNDERLINES).then(|| UnderlineStyle { color: Some(fg), thickness: px(1.), wavy: false }), strikethrough: None };
                                let shaped = window.text_system().shape_line(text.into(), px(12.5), &[run], None);
                                let _ = shaped.paint(point(origin.x + px(col as f32 * cw), y), px(ch), window, cx);
                                i = j.max(i + 1);
                            }
                        }
                        // 光标
                        if cursor.shape != alacritty_terminal::vte::ansi::CursorShape::Hidden {
                            let line = cursor.point.line.0 + offset;
                            if line >= 0 {
                                let rect = Bounds::new(point(origin.x + px(cursor.point.column.0 as f32 * cw), origin.y + px(line as f32 * ch)), size(px(cw), px(ch)));
                                if focused { window.paint_quad(fill(rect, theme.accent.opacity(0.85))); }
                                else { window.paint_quad(outline(rect, theme.accent, BorderStyle::default())); }
                            }
                        }
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{cell_at, sel_kind, SelKind}; // 不用 super::*：会引入 gpui 的 test 宏

    // 终端区域：左上角 (100, 50)，格子 8 x 17，80 列 x 24 行
    fn at(x: f32, y: f32) -> (usize, usize, bool) { cell_at(x, y, 100., 50., 8., 17., 80, 24) }

    #[test]
    fn 鼠标位置换算成格子_列_行_左右半边() {
        assert_eq!(at(100., 50.), (0, 0, false), "左上角第一格的左半边");
        assert_eq!(at(103.9, 50.), (0, 0, false), "格子宽 8，前 4 像素是左半边");
        assert_eq!(at(104., 50.), (0, 0, true), "刚过一半是右半边");
        assert_eq!(at(108., 67.), (1, 1, false), "下一列、下一行");
        assert_eq!(at(100. + 8. * 79. + 7., 50. + 17. * 23. + 16.), (79, 23, true), "最后一格的右下角");
    }

    #[test]
    fn 拖出终端区域_夹到边缘格() {
        assert_eq!(at(20., 50.), (0, 0, false), "拖到最左：第一列左半边，能选到行首");
        assert_eq!(at(900., 50.), (79, 0, true), "拖到最右：最后一列右半边，能选到行尾");
        assert_eq!(at(110., 10.), (1, 0, false), "拖到最上：第一行");
        assert_eq!(at(110., 900.), (1, 23, false), "拖到最下：最后一行");
    }

    #[test]
    fn 行列数为零或格子尺寸为零不崩() {
        // 行列数 / 格子尺寸都按至少 1 处理：不崩，位置在右边界之外 → 最后一格（唯一一格）的右半边
        assert_eq!(cell_at(5., 5., 0., 0., 0., 0., 0, 0), (0, 0, true));
    }

    #[test]
    fn 点击次数对应选区类型() {
        assert_eq!(sel_kind(0), SelKind::Chars);
        assert_eq!(sel_kind(1), SelKind::Chars);
        assert_eq!(sel_kind(2), SelKind::Word);
        assert_eq!(sel_kind(3), SelKind::Line);
        assert_eq!(sel_kind(7), SelKind::Line, "连点更多次仍是整行");
    }
}
