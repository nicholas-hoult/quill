//! 主工作区：标题栏、侧栏（文件 / 搜索 / Git）、标签页、编辑器、Agent 面板、状态栏、各类浮层。
use crate::actions::*;
use crate::agent::{AgentEvent, AgentPanel};
use crate::ai::Settings;
use crate::editor::{Editor, EditorEvent, EditorMode};
use crate::dnd::{self, DragEntry, DragTab, DropHint};
use crate::tabmenu::{self, CloseKind, TabInfo};
use crate::session;
use crate::ellipsis::ellipsize;
use crate::git::{self, Change};
use crate::palette::{CommandItem, Palette, PaletteEvent, PaletteMode};
use crate::settings_view::{SettingsEvent, SettingsView};
use crate::inline::{InlineAssist as InlineView, InlineEvent};
use crate::lsp::{self, LspEvent};
use crate::outline::{self, Symbol};
use crate::syntax;
use crate::terminal::TerminalView;
use crate::theme::{ActiveTheme, MONO_FONT, Theme, UI_FONT};
use crate::tree::{self, Hit, TreeRow};
use crate::ui::{btn, file_icon, icon, icon_button, kbd};
use gpui::{prelude::*, *};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
enum SideView { Files, Search, Git, Outline, Problems }

#[derive(Clone, Copy, PartialEq)]
enum Resize { Side, Agent, Term }

struct Tab {
    path: String,
    editor: Entity<Editor>,
    /// 固定标签（#16）：排在最左，批量关闭不动它，标签上用图钉代替关闭按钮
    pinned: bool,
    _sub: Subscription,
}

struct Toast { id: u64, text: String, error: bool }

/// 拖动时跟着光标走的小条（对标 Zed `DraggedProjectEntryView` / `DraggedTab`）：图标 + 名字（#15）
struct Ghost { name: String, is_dir: bool, offset: Point<Pixels> }

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        div().pl(self.offset.x + px(12.)).pt(self.offset.y + px(12.)).child(
            div().flex().items_center().gap(px(6.)).py(px(4.)).px(px(9.)).rounded(px(8.)).bg(t.elev).border_1().border_color(t.border_strong)
                .text_color(t.text).text_size(px(12.5)).font_family(UI_FONT)
                .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.3), offset: point(px(0.), px(6.)), blur_radius: px(16.), spread_radius: px(0.) }])
                .child(if self.is_dir { icon("folder", 14., t.dim).into_any_element() } else { file_icon(&self.name, cx).into_any_element() })
                .child(self.name.clone()),
        )
    }
}

enum Overlay {
    None,
    Palette(Entity<Palette>),
    Settings(Entity<SettingsView>),
    Prompt(Entity<PromptView>),
}

struct HoverCard { text: String, x: Pixels, y: Pixels }

struct Completion { items: Vec<lsp::CompletionItem>, sel: usize, anchor: usize, line: usize, x: Pixels, y: Pixels }

/// 文件树右键菜单
struct ContextMenu { pos: Point<Pixels>, path: String, is_dir: bool }

/// 标签页右键菜单（#16）：`ix` 是被右键的标签下标
struct TabMenu { pos: Point<Pixels>, ix: usize }

pub struct PromptView {
    focus: FocusHandle,
    title: String,
    input: Entity<Editor>,
    kind: PromptKind,
    _sub: Subscription,
}

#[derive(Clone)]
pub enum PromptKind { NewFile(String), NewFolder(String), Rename(String), ConfirmDelete(String), ConfirmClose(String), ConfirmQuit }

impl PromptKind {
    fn is_confirm(&self) -> bool { matches!(self, PromptKind::ConfirmDelete(_) | PromptKind::ConfirmClose(_) | PromptKind::ConfirmQuit) }
    fn ok_label(&self) -> &'static str { match self { PromptKind::ConfirmDelete(_) => "删除", PromptKind::ConfirmClose(_) => "放弃修改", PromptKind::ConfirmQuit => "放弃修改并退出", _ => "确定" } }
}

pub enum PromptEvent { Close, Submit(PromptKind, String) }
impl EventEmitter<PromptEvent> for PromptView {}

impl PromptView {
    fn new(title: &str, initial: &str, select: Option<std::ops::Range<usize>>, kind: PromptKind, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let confirm = kind.is_confirm();
        let input = cx.new(|cx| Editor::new(EditorMode::input(""), cx));
        input.update(cx, |e, cx| { e.set_text(initial, cx); if let Some(r) = select { e.sel = r; cx.notify(); } });
        let focus = cx.focus_handle();
        if !confirm { window.focus(&input.read(cx).focus); } else { window.focus(&focus); }
        let sub = cx.subscribe(&input, |this, _, ev: &EditorEvent, cx| match ev {
            EditorEvent::Submit => { let t = this.input.read(cx).text(); cx.emit(PromptEvent::Submit(this.kind.clone(), t)); }
            EditorEvent::Cancel => cx.emit(PromptEvent::Close),
            _ => {}
        });
        Self { focus, title: title.to_string(), input, kind, _sub: sub }
    }
}

impl Render for PromptView {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let confirm = self.kind.is_confirm();
        div().id("prompt-scrim").track_focus(&self.focus).on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| { match ev.keystroke.key.as_str() { "escape" => cx.emit(PromptEvent::Close), "enter" if this.kind.is_confirm() => { let t = this.input.read(cx).text(); cx.emit(PromptEvent::Submit(this.kind.clone(), t)); } _ => {} } })).absolute().inset_0().flex().justify_center().items_start().pt(px(160.)).bg(t.scrim).occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.emit(PromptEvent::Close)))
            .child(
                div().w(px(420.)).p(px(18.)).flex().flex_col().gap(px(12.)).rounded(px(14.)).bg(t.elev).border_1().border_color(t.border_strong)
                    .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.5), offset: point(px(0.), px(18.)), blur_radius: px(50.), spread_radius: px(0.) }])
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(self.title.clone()))
                    .when(!confirm, |d| d.child(div().h(px(36.)).px(px(12.)).flex().items_center().rounded(px(9.)).bg(t.bg).border_1().border_color(t.accent_line).child(div().flex_1().child(self.input.clone()))))
                    .child(div().flex().justify_end().gap(px(8.))
                        .child(btn("prompt-cancel", "取消", false, cx).on_click(cx.listener(|_, _, _, cx| cx.emit(PromptEvent::Close))))
                        .child(btn("prompt-ok", self.kind.ok_label(), true, cx).on_click(cx.listener(|this, _, _, cx| { let t = this.input.read(cx).text(); cx.emit(PromptEvent::Submit(this.kind.clone(), t)); })))),
            )
    }
}

pub struct Workspace {
    focus: FocusHandle,
    root: Option<PathBuf>,
    files: Vec<String>,
    tabs: Vec<Tab>,
    active: Option<usize>,
    expanded: HashSet<String>,
    rows: Vec<TreeRow>,
    tree_scroll: UniformListScrollHandle,
    selected: Option<String>,
    side_view: SideView,
    sidebar: bool,
    agent_open: bool,
    side_w: f32,
    agent_w: f32,
    side_t: f32,
    agent_t: f32,
    resizing: Option<(Resize, f32, f32)>,
    overlay: Overlay,
    menu: Option<ContextMenu>,
    tab_menu: Option<TabMenu>,
    /// 「所有标签」下拉：Some(点击位置) 表示展开
    tab_list: Option<Point<Pixels>>,
    tab_list_scroll: ScrollHandle,
    /// 还要连续重试几帧「滚到激活标签」：scroll_to_item 要等子项排版出来才生效，而生效发生在绘制阶段、不会自己触发下一帧
    scroll_frames: u8,
    /// 上次写进会话文件的内容（#18）：和当前状态一样就不重复写盘
    last_session: String,
    agent: Entity<AgentPanel>,
    terminal: Option<Entity<TerminalView>>,
    term_open: bool,
    term_h: f32,
    term_t: f32,
    search_input: Entity<Editor>,
    commit_input: Entity<Editor>,
    search_hits: Vec<Hit>,
    search_scroll: UniformListScrollHandle,
    find_input: Entity<Editor>,
    replace_input: Entity<Editor>,
    find_replace: bool,
    find_open: bool,
    tabs_scroll: ScrollHandle,
    split: bool,
    /// 分屏方向：true = 上下叠放（left_tab / right_tab 此时是上 / 下窗格）
    split_down: bool,
    left_tab: usize,
    right_tab: usize,
    focus_right: bool,
    warned_external: HashSet<String>,
    /// 文件移动的撤销栈（#15）
    move_history: dnd::MoveHistory,
    /// 拖动时的落点提示（只在 `cx.has_active_drag()` 时显示）
    drop_hint: Option<DropHint>,
    /// 拖动悬停在折叠文件夹上：（路径，序号），500ms 后自动展开
    hover_expand: Option<(String, u64)>,
    hover_seq: u64,
    stamps: HashMap<String, (std::time::SystemTime, u64)>,
    /// 字形图集预热：启动后前几帧各画一遍不可见的样例文字
    warm_frames: u8,
    inline: Option<Entity<InlineView>>,
    changes: Vec<Change>,
    branch: Option<String>,
    lsp_tx: async_channel::Sender<LspEvent>,
    lsp: HashMap<&'static str, Option<Arc<lsp::Client>>>,
    lsp_ready: HashSet<String>,
    diags: HashMap<String, Vec<lsp::RawDiag>>,
    doc_versions: HashMap<String, i64>,
    change_seq: HashMap<String, u64>,
    last_len: HashMap<String, usize>,
    hover: Option<HoverCard>,
    completion: Option<Completion>,
    comp_seq: u64,
    symbols: Vec<Symbol>,
    symbols_key: (String, u64),
    outline_scroll: UniformListScrollHandle,
    pub settings: Settings,
    toasts: Vec<Toast>,
    toast_seq: u64,
    recents: Vec<String>,
    _subs: Vec<Subscription>,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus.clone() }
}

/// 一段 UI 字体文字（13px，工作区根字号）的渲染宽度，用来自己做省略号（`ellipsis.rs`）
fn ui_text_width(window: &Window, s: &str, size: f32) -> f32 {
    if s.is_empty() { return 0.0; }
    let run = TextRun { len: s.len(), font: font(UI_FONT), color: hsla(0., 0., 0., 1.), background_color: None, underline: None, strikethrough: None };
    f32::from(window.text_system().shape_line(s.to_string().into(), px(size), &[run], None).width)
}

fn recents_path() -> Option<PathBuf> { Some(PathBuf::from(std::env::var("HOME").ok()?).join("Library/Application Support/Quill/recent.json")) }

/// 某个项目的会话文件（打开的标签、固定、分屏），按项目路径分文件（#18）
fn session_path(root: &str) -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var("HOME").ok()?).join("Library/Application Support/Quill/sessions").join(format!("{}.json", session::key(root))))
}

fn load_recents() -> Vec<String> {
    recents_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// 启动时该打开哪个项目：显式指定（QUILL_OPEN）优先，否则取「最近打开」里第一个仍存在的目录。
/// 目的：让启动后立刻有项目根目录，Claude Code 才能马上开始预热（#8）。
fn startup_root(explicit: Option<String>, recents: &[String], is_dir: impl Fn(&str) -> bool) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|p| !p.is_empty()) { return Some(PathBuf::from(p)); }
    recents.iter().find(|r| is_dir(r)).map(PathBuf::from)
}

pub fn system_is_dark(window: &Window) -> bool { matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark) }

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = Settings::load();
        let weak = cx.weak_entity();
        let agent = cx.new(|cx| AgentPanel::new(weak, settings.clone(), cx));
        let search_input = cx.new(|cx| Editor::new(EditorMode::input("在项目中搜索"), cx));
        let find_input = cx.new(|cx| Editor::new(EditorMode::input("查找"), cx));
        let replace_input = cx.new(|cx| Editor::new(EditorMode::input("替换为"), cx));
        let commit_input = cx.new(|cx| Editor::new(EditorMode::composer("提交信息…"), cx));
        let mut subs = vec![];
        subs.push(cx.subscribe_in(&agent, window, |this, _, ev: &AgentEvent, window, cx| match ev {
            AgentEvent::Apply { path, code, write_through } => this.apply_code(path.clone(), code.clone(), *write_through, window, cx),
            AgentEvent::ReviewFile { path, before } => this.review_written_file(path.clone(), before.clone(), window, cx),
            AgentEvent::OpenSettings => this.open_settings(window, cx),
            AgentEvent::Restore(plan) => this.restore_files(plan.clone(), window, cx),
            AgentEvent::Toast { text, error } => this.toast(text.clone(), *error, cx),
            AgentEvent::ModeChanged { mode } => {
                this.settings.acp_mode = mode.clone();
                let _ = this.settings.save();
            }
            AgentEvent::ConfigSaved { model, effort } => {
                this.settings.acp_model = model.clone();
                this.settings.acp_effort = effort.clone();
                let _ = this.settings.save();
            }
            AgentEvent::ModelChanged { model, models } => {
                this.settings.model = model.clone();
                this.settings.models = models.clone();
                let _ = this.settings.save();
                cx.notify();
            }
        }));
        subs.push(cx.subscribe(&commit_input, |this, _, ev: &EditorEvent, cx| match ev { EditorEvent::Submit => this.do_commit(cx), EditorEvent::Changed => cx.notify(), _ => {} }));
        subs.push(cx.subscribe(&search_input, |this, _, ev: &EditorEvent, cx| if let EditorEvent::Changed = ev { this.run_search(cx) }));
        subs.push(cx.subscribe_in(&find_input, window, |this, input, ev: &EditorEvent, window, cx| match ev {
            EditorEvent::Changed => { let q = input.read(cx).text(); if let Some(e) = this.active_editor() { e.update(cx, |e, cx| e.set_search(Some(q), cx)); } }
            EditorEvent::Submit => { if let Some(e) = this.active_editor() { e.update(cx, |e, cx| e.find_step(true, cx)); } }
            EditorEvent::Cancel => this.close_find(window, cx),
            _ => {}
        }));
        subs.push(cx.observe_window_activation(window, |this, window, cx| { if window.is_window_active() { this.check_external_changes(cx); } }));
        subs.push(cx.subscribe_in(&replace_input, window, |this, _, ev: &EditorEvent, window, cx| match ev {
            EditorEvent::Submit => this.do_replace(false, cx),
            EditorEvent::Cancel => this.close_find(window, cx),
            _ => {}
        }));
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            if this.update(cx, |w, cx| w.check_external_changes(cx)).is_err() { break; }
        }).detach();
        // 点红色关闭按钮时同样要确认
        let weak_self = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak_self.update(cx, |w, cx| { if w.has_dirty(cx) { w.request_quit(window, cx); false } else { true } }).unwrap_or(true)
        });
        let (lsp_tx, lsp_rx) = async_channel::unbounded::<LspEvent>();
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = lsp_rx.recv().await {
                if this.update(cx, |w, cx| w.on_lsp_event(ev, cx)).is_err() { break; }
            }
        }).detach();
        let mut this = Self {
            focus: cx.focus_handle(), root: None, files: vec![], tabs: vec![], active: None, expanded: HashSet::new(), rows: vec![], tree_scroll: UniformListScrollHandle::new(),
            selected: None, side_view: SideView::Files, sidebar: settings.sidebar, agent_open: settings.agent_open, side_w: settings.side_w.clamp(180.0, 520.0), agent_w: settings.agent_w.clamp(320.0, 900.0), side_t: if settings.sidebar { 1.0 } else { 0.0 }, agent_t: if settings.agent_open { 1.0 } else { 0.0 }, resizing: None,
            overlay: Overlay::None, menu: None, tab_menu: None, tab_list: None, tab_list_scroll: ScrollHandle::new(), scroll_frames: 0, last_session: String::new(), agent, terminal: None, term_open: false, term_h: settings.term_h.clamp(120.0, 620.0), term_t: 0.0, search_input, commit_input, search_hits: vec![], search_scroll: UniformListScrollHandle::new(), find_input, replace_input, find_replace: false, find_open: false, tabs_scroll: ScrollHandle::new(), split: false, split_down: false, left_tab: 0, right_tab: 0, focus_right: false, warned_external: HashSet::new(), move_history: Default::default(), drop_hint: None, hover_expand: None, hover_seq: 0, stamps: HashMap::new(), warm_frames: 3,
            inline: None, changes: vec![], branch: None, lsp_tx, lsp: HashMap::new(), lsp_ready: HashSet::new(), diags: HashMap::new(), doc_versions: HashMap::new(), change_seq: HashMap::new(), last_len: HashMap::new(), hover: None, completion: None, comp_seq: 0, symbols: vec![], symbols_key: (String::new(), u64::MAX), outline_scroll: UniformListScrollHandle::new(), settings, toasts: vec![], toast_seq: 0, recents: load_recents(), _subs: subs,
        };
        this.apply_theme(window, cx);
        this
    }

    /// 告诉对话面板当前打开的文件。面板是缓存视图（见 `agent_view`），只在自己 notify 时才重新渲染，
    /// 所以外部改它的状态必须同时 notify；值没变就不通知，免得白白重建整个对话
    fn set_agent_file(&self, rel: Option<String>, cx: &mut Context<Self>) {
        self.agent.update(cx, |a, cx| { if a.active_file != rel { a.active_file = rel; cx.notify(); } });
    }

    /// 对话面板的挂载元素：打字、光标移动这类与对话无关的刷新不再让它重新布局和绘制（长对话下每次按键省几十毫秒）
    fn agent_view(&self) -> AnyView {
        AnyView::from(self.agent.clone()).cached(StyleRefinement::default().size_full())
    }

    pub fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = match self.settings.theme.as_str() { "dark" => true, "light" => false, _ => system_is_dark(window) };
        cx.set_global(if dark { Theme::dark() } else { Theme::light() });
        window.refresh(); // 缓存视图（对话面板）要强制重绘才会换色
        cx.notify();
    }

    // ---------- 工具 ----------

    /// 把当前布局写进设置文件（拖拽结束、开合面板时调用）
    fn save_layout(&mut self) {
        self.settings.side_w = self.side_w;
        self.settings.agent_w = self.agent_w;
        self.settings.term_h = self.term_h;
        self.settings.sidebar = self.sidebar;
        self.settings.agent_open = self.agent_open;
        let _ = self.settings.save();
    }


    // ---------- 语言服务（LSP）----------

    fn lang_key(path: &str) -> Option<&'static str> {
        Some(match syntax::lang_for_path(path)? {
            syntax::Lang::Rust => "rust",
            syntax::Lang::JavaScript | syntax::Lang::TypeScript | syntax::Lang::Tsx => "typescript",
            syntax::Lang::Python => "python",
            syntax::Lang::Go => "go",
            _ => return None,
        })
    }

    fn language_id(path: &str) -> &'static str {
        match path.rsplit('.').next().unwrap_or("") { "rs" => "rust", "ts" => "typescript", "tsx" => "typescriptreact", "js" | "mjs" | "cjs" => "javascript", "jsx" => "javascriptreact", "py" => "python", "go" => "go", _ => "plaintext" }
    }

    /// 取（必要时启动）该文件语言对应的语言服务器；没装 / 启动失败就记一笔，不再重试
    fn lsp_client(&mut self, path: &str) -> Option<Arc<lsp::Client>> {
        let key = Self::lang_key(path)?;
        if let Some(slot) = self.lsp.get(key) { return slot.clone(); }
        let root = self.root.clone()?;
        let client = lsp::server_command(key).and_then(|(cmd, args)| lsp::Client::start(&cmd, &args, &root, key, self.lsp_tx.clone()).ok());
        self.lsp.insert(key, client.clone());
        client
    }

    fn on_lsp_event(&mut self, ev: LspEvent, cx: &mut Context<Self>) {
        match &ev {
            LspEvent::Ready(tag) => { self.lsp_ready.insert(tag.clone()); }
            LspEvent::Exited(tag) => {
                let hint = match tag.as_str() { "rust" => "rust-analyzer（运行 rustup component add rust-analyzer 安装）", "typescript" => "typescript-language-server（npm i -g typescript-language-server typescript）", "python" => "pyright-langserver（npm i -g pyright）", "go" => "gopls（go install golang.org/x/tools/gopls@latest）", _ => "语言服务器" };
                let msg = if self.lsp_ready.remove(tag) { format!("{tag} 语言服务器已退出") } else { format!("没能启动 {hint}") };
                if let Some(k) = ["rust", "typescript", "python", "go"].into_iter().find(|k| *k == tag) { self.lsp.insert(k, None); }
                self.toast(msg, true, cx);
            }
            _ => {}
        }
        if let LspEvent::Diagnostics { uri, diags } = ev {
            let Some(path) = lsp::uri_to_path(&uri) else { return };
            if let Some(t) = self.tabs.iter().find(|t| t.path == path) { let d = diags.clone(); t.editor.update(cx, |e, cx| e.set_diagnostics(&d, cx)); }
            if diags.is_empty() { self.diags.remove(&path); } else { self.diags.insert(path, diags); }
            cx.notify();
        }
    }

    fn lsp_did_open(&mut self, path: &str, text: &str, _cx: &mut Context<Self>) {
        let Some(c) = self.lsp_client(path) else { return };
        self.doc_versions.insert(path.to_string(), 1);
        self.last_len.insert(path.to_string(), text.len());
        c.notify("textDocument/didOpen", serde_json::json!({ "textDocument": { "uri": lsp::path_to_uri(path), "languageId": Self::language_id(path), "version": 1, "text": text } }));
    }

    fn lsp_did_close(&mut self, path: &str) {
        if let Some(Some(c)) = Self::lang_key(path).and_then(|k| self.lsp.get(k)) { c.notify("textDocument/didClose", serde_json::json!({ "textDocument": { "uri": lsp::path_to_uri(path) } })); }
        self.doc_versions.remove(path);
        self.diags.remove(path);
    }

    /// 内容变化：防抖后把全文同步给语言服务器；输入标识符 / `.` / `::` 时自动触发补全
    fn on_editor_changed(&mut self, path: &str, ed: &Entity<Editor>, cx: &mut Context<Self>) {
        if path.is_empty() || !self.doc_versions.contains_key(path) { return; }
        let seq = self.change_seq.entry(path.to_string()).or_insert(0);
        *seq += 1;
        let (my, p) = (*seq, path.to_string());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            let _ = this.update(cx, |w, cx| {
                if w.change_seq.get(&p) != Some(&my) { return; }
                let Some(text) = w.file_text(&p, cx) else { return };
                let v = w.doc_versions.entry(p.clone()).or_insert(1);
                *v += 1;
                let ver = *v;
                if let Some(Some(c)) = Self::lang_key(&p).and_then(|k| w.lsp.get(k)) {
                    c.notify("textDocument/didChange", serde_json::json!({ "textDocument": { "uri": lsp::path_to_uri(&p), "version": ver }, "contentChanges": [{ "text": text }] }));
                }
            });
        }).detach();
        // 自动补全：只在「刚输入了 1~2 个字符」且光标前是标识符字符、`.` 或 `:` 时
        let (len, trigger, reviewing) = ed.read_with(cx, |e, _| {
            let c = e.cursor();
            let prev = e.buffer.slice(e.buffer.prev_boundary(c)..c);
            (e.buffer.len(), prev.chars().next().map(|ch| ch.is_alphanumeric() || ch == '_' || ch == '.' || ch == ':').unwrap_or(false), e.in_review())
        });
        let old = self.last_len.insert(path.to_string(), len).unwrap_or(len);
        let typed = len > old && len - old <= 2;
        if (typed && trigger && !reviewing) || (self.completion.is_some() && !reviewing) {
            self.comp_seq += 1;
            let my = self.comp_seq;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(160)).await;
                let _ = this.update(cx, |w, cx| { if w.comp_seq == my { w.request_completion(false, cx); } });
            }).detach();
        }
    }

    fn on_editor_moved(&mut self, ed: &Entity<Editor>, cx: &mut Context<Self>) {
        let (line, c) = ed.read_with(cx, |e, _| (e.buffer.line_of(e.cursor()), e.cursor()));
        let close = self.completion.as_ref().map(|k| k.line != line || c < k.anchor).unwrap_or(false);
        if close || self.hover.is_some() { self.close_popups(cx); }
    }

    fn close_popups(&mut self, cx: &mut Context<Self>) {
        self.hover = None;
        self.completion = None;
        if let Some(e) = self.active_editor() { e.update(cx, |e, _| e.intercept = false); }
        cx.notify();
    }

    fn request_completion(&mut self, explicit: bool, cx: &mut Context<Self>) {
        let Some(ed) = self.active_editor() else { return };
        let Some(path) = ed.read(cx).path.clone() else { return };
        let Some(c) = self.lsp_client(&path) else { return };
        if !c.ready.load(std::sync::atomic::Ordering::SeqCst) { return; }
        let (line, col) = ed.read_with(cx, |e, _| e.lsp_position(e.cursor()));
        let rx = c.request("textDocument/completion", serde_json::json!({ "textDocument": { "uri": lsp::path_to_uri(&path) }, "position": { "line": line, "character": col }, "context": { "triggerKind": 1 } }));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(resp)) = rx.recv().await else { return };
            let items = lsp::parse_completion(&resp);
            let _ = this.update(cx, |w, cx| w.show_completion(items, explicit, cx));
        }).detach();
    }

    fn show_completion(&mut self, items: Vec<lsp::CompletionItem>, explicit: bool, cx: &mut Context<Self>) {
        let Some(ed) = self.active_editor() else { return };
        let (anchor, prefix, line, pos, origin, lh, prev) = ed.read_with(cx, |e, _| {
            let a = e.word_start();
            let c = e.cursor();
            (a, e.buffer.slice(a..c), e.buffer.line_of(c), e.layout.position_of(c, e.mode.line_height), e.layout.bounds.origin, e.mode.line_height, e.buffer.slice(e.buffer.prev_boundary(c)..c))
        });
        // 没有前缀时，只有刚输入 `.` / `:` 或手动触发才显示；数字开头不是标识符
        if (prefix.is_empty() && !explicit && prev != "." && prev != ":") || prefix.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) { self.close_popups(cx); return; }
        let pl = prefix.to_lowercase();
        let items: Vec<lsp::CompletionItem> = items.into_iter().filter(|i| i.label.to_lowercase().starts_with(&pl) && i.insert != prefix).take(60).collect();
        let Some((x, y)) = pos else { return };
        if items.is_empty() { self.close_popups(cx); return; }
        ed.update(cx, |e, _| e.intercept = true);
        self.hover = None;
        self.completion = Some(Completion { items, sel: 0, anchor, line, x: x - origin.x, y: y - origin.y + px(lh) });
        cx.notify();
    }

    fn completion_step(&mut self, d: isize, cx: &mut Context<Self>) {
        if let Some(c) = &mut self.completion {
            let n = c.items.len() as isize;
            c.sel = ((c.sel as isize + d).rem_euclid(n)) as usize;
            cx.notify();
        }
    }

    fn accept_selected_completion(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.completion.take() else { return };
        let Some(item) = c.items.get(c.sel).cloned() else { return };
        if let Some(ed) = self.active_editor() { ed.update(cx, |e, cx| { e.intercept = false; e.accept_completion(c.anchor, &item.insert, cx); }); }
        cx.notify();
    }

    fn show_hover(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.active_editor() else { return };
        let Some(path) = ed.read(cx).path.clone() else { return };
        let Some(c) = self.lsp_client(&path) else { self.toast("这个语言没有可用的语言服务器", true, cx); return };
        let (line, col) = ed.read_with(cx, |e, _| e.lsp_position(e.cursor()));
        let rx = c.request("textDocument/hover", serde_json::json!({ "textDocument": { "uri": lsp::path_to_uri(&path) }, "position": { "line": line, "character": col } }));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(resp)) = rx.recv().await else { return };
            let text = lsp::parse_hover(&resp);
            let _ = this.update(cx, |w, cx| {
                let Some(text) = text else { w.toast("这里没有悬停信息", false, cx); return };
                let Some(ed) = w.active_editor() else { return };
                let (pos, origin, lh) = ed.read_with(cx, |e, _| (e.layout.position_of(e.cursor(), e.mode.line_height), e.layout.bounds.origin, e.mode.line_height));
                let Some((x, y)) = pos else { return };
                w.completion = None;
                w.hover = Some(HoverCard { text, x: x - origin.x, y: y - origin.y + px(lh) });
                cx.notify();
            });
        }).detach();
    }

    fn goto_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.active_editor() else { return };
        let Some(path) = ed.read(cx).path.clone() else { return };
        let Some(c) = self.lsp_client(&path) else { self.toast("这个语言没有可用的语言服务器", true, cx); return };
        let (line, col) = ed.read_with(cx, |e, _| e.lsp_position(e.cursor()));
        let rx = c.request("textDocument/definition", serde_json::json!({ "textDocument": { "uri": lsp::path_to_uri(&path) }, "position": { "line": line, "character": col } }));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(resp)) = rx.recv().await else { return };
            let _ = this.update_in(cx, |w, window, cx| match lsp::parse_definition(&resp).and_then(|(u, l, c)| Some((lsp::uri_to_path(&u)?, l, c))) {
                Some((p, l, c)) => {
                    w.open_file(&p, None, window, cx);
                    if let Some(e) = w.active_editor() { e.update(cx, |e, cx| e.goto_lsp(l, c, cx)); }
                }
                None => w.toast("没有找到定义", false, cx),
            });
        }).detach();
    }

    /// 当前已知的全部诊断（绝对路径 → 诊断），给 Agent 的 diagnostics 工具用
    pub fn all_diags(&self) -> Vec<(String, Vec<lsp::RawDiag>)> {
        self.diags.iter().map(|(p, d)| (p.clone(), d.clone())).collect()
    }

    fn diag_counts(&self) -> (usize, usize) {
        let all = self.diags.values().flatten();
        let (mut e, mut w) = (0, 0);
        for d in all { if d.severity == 1 { e += 1; } else if d.severity == 2 { w += 1; } }
        (e, w)
    }

    fn completion_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.theme().clone();
        let c = self.completion.as_ref()?;
        let rows = c.items.len().min(8);
        let h = rows as f32 * 28.0 + 10.0;
        let avail = self.active_editor().map(|e| f32::from(e.read(cx).layout.bounds.size.height)).unwrap_or(600.0);
        let top = if f32::from(c.y) + h > avail - 8.0 { (f32::from(c.y) - 22.0 - h - 6.0).max(4.0) } else { f32::from(c.y) + 2.0 };
        let start = if c.sel >= rows { c.sel + 1 - rows } else { 0 };
        Some(
            div().absolute().left(c.x.max(px(8.))).top(px(top)).w(px(380.)).p(px(5.)).rounded(px(11.)).bg(t.elev).border_1().border_color(t.border_strong).overflow_hidden()
                .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.4), offset: point(px(0.), px(12.)), blur_radius: px(32.), spread_radius: px(0.) }])
                .children(c.items.iter().enumerate().skip(start).take(rows).map(|(i, it)| {
                    let sel = i == c.sel;
                    let kcol = match it.kind { 2 | 3 | 4 => t.syntax(syntax::Kind::Function), 7 | 8 | 13 | 22 => t.syntax(syntax::Kind::Type), 6 | 5 | 10 => t.syntax(syntax::Kind::Property), 14 => t.syntax(syntax::Kind::Keyword), 21 => t.syntax(syntax::Kind::Constant), _ => t.dim };
                    div().h(px(28.)).px(px(8.)).flex().items_center().gap(px(10.)).rounded(px(7.)).when(sel, |d| d.bg(t.accent_soft))
                        .child(div().w(px(36.)).flex_none().text_size(px(10.5)).font_family(MONO_FONT).text_color(kcol).child(lsp::kind_label(it.kind)))
                        .child(div().flex_none().font_family(MONO_FONT).text_size(px(12.5)).text_color(if sel { t.text } else { t.dim }).child(it.label.clone()))
                        .child(div().flex_1().min_w_0().truncate().text_size(px(11.5)).text_color(t.faint).text_right().child(it.detail.clone()))
                }))
                .into_any_element(),
        )
    }

    fn hover_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.theme().clone();
        let h = self.hover.as_ref()?;
        let mut col = div().flex().flex_col().gap(px(8.));
        for seg in crate::blocks::parse_segments(&h.text) {
            col = col.child(match seg {
                crate::blocks::Segment::Code { block, .. } => crate::ui::code_snippet(&block.code, &block.lang, cx),
                crate::blocks::Segment::Text(tx) => crate::ui::md_text(&tx, cx),
            });
        }
        Some(
            div().absolute().left(h.x.max(px(8.))).top(h.y + px(4.)).w(px(520.)).max_h(px(300.)).p(px(12.)).rounded(px(12.)).bg(t.elev).border_1().border_color(t.border_strong).overflow_hidden()
                .text_size(px(12.5)).line_height(px(19.)).text_color(t.text)
                .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.4), offset: point(px(0.), px(12.)), blur_radius: px(32.), spread_radius: px(0.) }])
                .child(col).into_any_element(),
        )
    }

    fn problems_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let mut files: Vec<(String, Vec<lsp::RawDiag>)> = self.diags.iter().map(|(p, d)| (p.clone(), d.clone())).collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        if files.is_empty() { return div().p(px(24.)).text_color(t.faint).flex().flex_col().items_center().gap(px(6.)).child(icon("check", 20., t.add)).child("没有问题").into_any_element(); }
        let mut rows: Vec<AnyElement> = vec![];
        for (fi, (path, diags)) in files.iter().enumerate() {
            let name = path.rsplit('/').next().unwrap_or(path).to_string();
            rows.push(div().px(px(10.)).pt(px(10.)).pb(px(3.)).flex().items_center().gap(px(6.)).child(file_icon(&name, cx)).child(div().font_weight(FontWeight::MEDIUM).child(name)).child(div().text_color(t.faint).text_size(px(11.)).child(self.rel(path))).into_any_element());
            for (di, d) in diags.iter().enumerate() {
                let (p2, line, col) = (path.clone(), d.start.0, d.start.1);
                let color = match d.severity { 1 => t.del, 2 => t.modified, _ => t.dim };
                rows.push(
                    div().id(("prob", fi * 10_000 + di)).mx(px(6.)).px(px(10.)).py(px(5.)).flex().gap(px(8.)).rounded(px(7.)).cursor_pointer().hover(|s| s.bg(t.hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_file(&p2, None, window, cx);
                            if let Some(e) = this.active_editor() { e.update(cx, |e, cx| e.goto_lsp(line, col, cx)); }
                        }))
                        .child(div().mt(px(5.)).size(px(7.)).flex_none().rounded_full().bg(color))
                        .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_color(t.text).child(d.message.lines().next().unwrap_or("").to_string())).child(div().text_size(px(11.)).text_color(t.faint).child(format!("第 {} 行{}", d.start.0 + 1, if d.source.is_empty() { String::new() } else { format!(" · {}", d.source) }))))
                        .into_any_element(),
                );
            }
        }
        div().id("problems").flex_1().min_h_0().overflow_y_scroll().pb(px(10.)).children(rows).into_any_element()
    }

    /// 开发脚本用：对当前编辑器做一次鼠标按下（和真实点击走同一条代码路径）
    pub fn debug_click(&mut self, x: f32, y: f32, clicks: usize, cx: &mut Context<Self>) {
        if let Some(e) = self.active_editor() { e.update(cx, |e, cx| { e.mouse_down(point(px(x), px(y)), clicks, false, cx); e.dragging = false; }); }
    }

    /// 近乎透明的样例文字，铺在最底层（会被后面不透明的界面盖住），让字形栅格化进图集（见 warm_frames）。
    /// 不能裁剪：被裁掉的字形不会栅格化，预热就没有效果。
    fn warm_element(t: &Theme) -> Div {
        let ascii: String = (32u8..127).map(|c| c as char).collect();
        let cjk = "文件搜索改动大纲问题对话终端设置编辑保存关闭打开项目命令跳转符号折叠拆分查找替换提交暂存应用拒绝接受全部审阅模型发送停止复制已的是在有和不这我你他个为中上下来到说要会可以";
        let mut col = div().absolute().left(px(0.)).top(px(0.)).w(px(1100.)).flex().flex_col().whitespace_nowrap().text_color(hsla(0., 0., t.text.l, 0.004));
        for (family, size) in [(MONO_FONT, 13.0f32), (MONO_FONT, 12.0), (UI_FONT, 13.0), (UI_FONT, 12.0), (UI_FONT, 11.5)] {
            // 同一串文字用不同的亚像素偏移各画一遍（字形栅格化按 X、Y 各 4 档亚像素位置分版本）。
            // 行高固定成编辑器的 21px：编辑器每行基线的小数部分是固定的，默认行高（字号×1.3）
            // 会让行顶累加出小数，Y 方向的档位对不上，编辑器真正用到的那一档就没被预热
            for off in [0.0f32, 0.25, 0.5, 0.75] {
                col = col.child(div().ml(px(off)).h(px(21.)).line_height(px(21.)).font_family(family).text_size(px(size)).child(ascii.clone()));
            }
            col = col.child(div().h(px(21.)).line_height(px(21.)).font_family(family).text_size(px(size)).child(cjk.to_string()));
        }
        col
    }

    pub fn root_path(&self) -> Option<PathBuf> { self.root.clone() }

    fn active_editor(&self) -> Option<Entity<Editor>> { self.active.and_then(|i| self.tabs.get(i)).map(|t| t.editor.clone()) }

    /// 当前文件的符号列表（按文本版本缓存）
    fn ensure_symbols(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.active_editor() else { self.symbols.clear(); self.symbols_key = (String::new(), u64::MAX); return };
        let (path, ver) = ed.read_with(cx, |e, _| (e.path.clone().unwrap_or_default(), e.symbols_version));
        if self.symbols_key == (path.clone(), ver) { return; }
        self.symbols_key = (path, ver);
        self.symbols = ed.read(cx).symbols.clone();
    }

    /// 回到窗口时检查外部修改：没有未保存改动就自动重载，有就提醒一次
    /// 聊天面板是否打开（面板据此决定要不要提前起 Agent，#8）
    pub fn agent_is_open(&self) -> bool { self.agent_open }

    fn check_external_changes(&mut self, cx: &mut Context<Self>) {
        let mut conflicts = vec![];
        let mut reloaded = false;
        for t in &self.tabs {
            // 先看修改时间和大小，没变就不读文件内容（轮询每 1.5 秒一次，不能每次都读盘）
            let Ok(meta) = std::fs::metadata(&t.path) else { continue };
            let stamp = (meta.modified().unwrap_or(std::time::UNIX_EPOCH), meta.len());
            if self.stamps.get(&t.path) == Some(&stamp) { continue; }
            self.stamps.insert(t.path.clone(), stamp);
            let Ok(disk) = std::fs::read_to_string(&t.path) else { continue };
            let ed = t.editor.clone();
            if !ed.read(cx).disk_differs(&disk) { self.warned_external.remove(&t.path); continue; }
            if ed.update(cx, |e, cx| e.reload_from_disk(&disk, cx)) { reloaded = true; }
            else if self.warned_external.insert(t.path.clone()) { conflicts.push(t.path.rsplit('/').next().unwrap_or(&t.path).to_string()); }
        }
        if !conflicts.is_empty() { self.toast(format!("{} 在磁盘上被修改，而这里有未保存的改动", conflicts.join("、")), true, cx); }
        if reloaded { self.refresh(cx); self.reload_heads(cx); }
    }

    fn do_replace(&mut self, all: bool, cx: &mut Context<Self>) {
        let with = self.replace_input.read(cx).text();
        let Some(ed) = self.active_editor() else { return };
        if all {
            let n = ed.update(cx, |e, cx| e.replace_all_matches(&with, cx));
            self.toast(if n == 0 { "没有可替换的内容".to_string() } else { format!("已替换 {n} 处") }, false, cx);
        } else { ed.update(cx, |e, cx| e.replace_current(&with, cx)); }
    }

    pub fn file_text_rel(&self, rel: &str, cx: &App) -> Option<String> {
        let root = self.root.as_ref()?;
        let abs = root.join(rel).to_string_lossy().to_string();
        self.file_text(&abs, cx)
    }

    pub fn file_text(&self, abs: &str, cx: &App) -> Option<String> {
        if let Some(t) = self.tabs.iter().find(|t| t.path == abs) { return Some(t.editor.read(cx).text()); }
        std::fs::read_to_string(abs).ok()
    }

    fn rel(&self, abs: &str) -> String {
        self.root.as_ref().and_then(|r| Path::new(abs).strip_prefix(r).ok()).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| abs.to_string())
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.toast_seq += 1;
        let id = self.toast_seq;
        self.toasts.push(Toast { id, text: text.into(), error });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(3600)).await;
            let _ = this.update(cx, |w, cx| { w.toasts.retain(|t| t.id != id); cx.notify(); });
        }).detach();
        cx.notify();
    }

    // ---------- 项目 ----------

    /// 启动时调用：打开 QUILL_OPEN 指定的项目，否则打开上次的项目；都没有就停在欢迎页。
    pub fn open_startup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = startup_root(std::env::var("QUILL_OPEN").ok(), &self.recents, |r| std::path::Path::new(r).is_dir()) {
            self.open_root(p, window, cx);
        }
    }

    pub fn open_root(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.clear();
        self.active = None;
        self.split = false;
        self.split_down = false;
        self.left_tab = 0;
        self.right_tab = 0;
        self.focus_right = false;
        self.terminal = None;
        self.term_open = false;
        self.lsp.clear();
        self.lsp_ready.clear();
        self.diags.clear();
        self.doc_versions.clear();
        self.hover = None;
        self.completion = None;
        self.expanded.clear();
        self.root = Some(path.clone());
        let s = path.to_string_lossy().to_string();
        self.recents.retain(|r| *r != s);
        self.recents.insert(0, s);
        self.recents.truncate(10);
        if let Some(p) = recents_path() {
            if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
            let _ = std::fs::write(p, serde_json::to_string(&self.recents).unwrap_or_default());
        }
        window.set_window_title(&format!("{} — Quill", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
        self.refresh(cx);
        window.focus(&self.focus);
        self.restore_session(window, cx);
    }

    /// 当前打开的标签 / 固定 / 激活 / 分屏，用来写会话文件
    fn current_session(&self) -> session::Saved {
        let path_of = |i: usize| self.tabs.get(i).map(|t| t.path.clone());
        session::Saved {
            tabs: self.tabs.iter().map(|t| t.path.clone()).collect(),
            pinned_count: self.pinned_count(),
            active: self.active.and_then(path_of),
            split: if self.split { path_of(self.left_tab).zip(path_of(self.right_tab)).map(|(left, right)| session::Split { left, right, focus_right: self.focus_right, down: self.split_down }) } else { None },
        }
    }

    /// 标签 / 分屏有变化就写会话文件（每帧渲染时对比一下，没变化不写盘）。
    /// 放在渲染里是因为改标签的入口太多（点击、拖动、右键菜单、命令、重命名关闭…），挨个加容易漏。
    fn persist_session(&mut self) {
        let Some(root) = self.root.as_ref().map(|r| r.to_string_lossy().to_string()) else { return };
        let text = session::encode(&self.current_session());
        if text == self.last_session { return; }
        if let Some(p) = session_path(&root) {
            if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
            let _ = std::fs::write(p, &text);
        }
        self.last_session = text;
    }

    /// 打开项目后恢复上次的标签（对标 Zed `SerializedPane::deserialize_to`，见 `session.rs`）
    fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.as_ref().map(|r| r.to_string_lossy().to_string()) else { return };
        let saved = session_path(&root).and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| session::decode(&t));
        let Some(saved) = saved else { return };
        let plan = session::plan(&saved, |p| Path::new(p).is_file());
        for t in &plan.tabs { self.open_file(t, None, window, cx); }
        // 打开失败的标签不在 self.tabs 里：按路径对应，不按下标
        let order = |p: &str| plan.tabs.iter().position(|t| t == p);
        for tab in self.tabs.iter_mut() { tab.pinned = order(&tab.path).is_some_and(|i| i < plan.pinned_count); }
        let idx = |this: &Self, i: usize| plan.tabs.get(i).and_then(|p| this.tabs.iter().position(|t| &t.path == p));
        if let Some(sp) = &plan.split {
            if let (Some(l), Some(r)) = (idx(self, sp.first), idx(self, sp.second)) { self.split = true; self.split_down = sp.down; self.left_tab = l; self.right_tab = r; self.focus_right = sp.focus_second; }
        }
        // 最后打开激活的标签：它拿到焦点，分屏时落在对应窗格
        if let Some(path) = plan.active.and_then(|a| plan.tabs.get(a)).cloned() { self.open_file(&path, None, window, cx); }
        // 清空 last_session：下一帧渲染会把清理后的状态（跳过了已删除的文件）写回会话文件
        self.last_session.clear();
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        self.rows = tree::build_rows(&root, &self.expanded);
        let r2 = root.clone();
        cx.spawn(async move |this, cx| {
            let r3 = r2.clone();
            let (files, changes, branch) = cx.background_executor().spawn(async move {
                let s = r3.to_string_lossy().to_string();
                (tree::list_files(&r3, 30_000), git::status(&s), git::branch(&s))
            }).await;
            let _ = this.update(cx, |w, cx| {
                let root = w.root.clone();
                w.agent.update(cx, |a, cx| a.set_files(files.clone(), root, cx));
                w.files = files; w.changes = changes; w.branch = branch;
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn pick_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("打开".into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update_in(cx, |w, window, cx| w.open_root(p, window, cx));
                }
            }
        }).detach();
    }

    /// 切换当前标签；分屏时替换当前聚焦窗格里的文件（目标文件已在另一窗格就直接聚焦那边）
    fn set_active_tab(&mut self, i: usize) {
        if self.split {
            let other = if self.focus_right { self.left_tab } else { self.right_tab };
            if i == other { self.focus_right = !self.focus_right; }
            else if self.focus_right { self.right_tab = i; } else { self.left_tab = i; }
        }
        self.active = Some(i);
        // 滚到可见：固定标签在滚动区外，下标要减去固定数（对标 Zed update_active_tab）
        if let Some(ix) = tabmenu::scroll_index(i, self.pinned_count()) { self.tabs_scroll.scroll_to_item(ix); }
        self.scroll_frames = 3;
    }

    fn toggle_split(&mut self, cx: &mut Context<Self>) { self.toggle_split_dir(false, cx) }

    /// 拆分 / 取消拆分：`down` = 上下叠放（⌥⌘S / 命令面板「向下拆分」），否则左右并排（⌘\）。
    /// 已经拆分时不管哪个方向，都是取消分屏。
    fn toggle_split_dir(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.split { self.split = false; cx.notify(); return; }
        let Some(a) = self.active else { return };
        let Some(o) = (0..self.tabs.len()).rev().find(|&i| i != a) else { self.toast(if down { "再打开一个文件才能向下拆分" } else { "再打开一个文件才能向右拆分" }, false, cx); return };
        self.split = true;
        self.split_down = down;
        self.left_tab = a;
        self.right_tab = o;
        self.focus_right = false;
        cx.notify();
    }

    fn focus_pane(&mut self, right: bool, cx: &mut Context<Self>) {
        if !self.split || self.focus_right == right { return; }
        self.focus_right = right;
        let i = if right { self.right_tab } else { self.left_tab };
        self.active = Some(i);
        if let Some(t) = self.tabs.get(i) { let rel = self.rel(&t.path); self.set_agent_file(Some(rel), cx); }
        self.close_popups(cx);
        cx.notify();
    }

    pub fn open_file(&mut self, abs: &str, line: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let t_open = std::time::Instant::now();
        let perf = std::env::var("QUILL_PERF").is_ok();
        let mut stages: Vec<(&'static str, u128)> = vec![];
        if let Some(i) = self.tabs.iter().position(|t| t.path == abs) {
            self.set_active_tab(i);
        } else {
            let text = match std::fs::read(abs) {
                Ok(b) => match String::from_utf8(b) { Ok(s) => s, Err(_) => { self.toast("不是 UTF-8 文本文件，无法打开", true, cx); return; } },
                Err(e) => { self.toast(format!("无法打开：{e}"), true, cx); return; }
            };
            stages.push(("读文件", t_open.elapsed().as_micros()));
            let editor = cx.new(|cx| { let mut e = Editor::new(EditorMode::code(), cx); e.open(Some(abs.to_string()), &text, cx); e });
            stages.push(("创建编辑器", t_open.elapsed().as_micros()));
            let sub = cx.subscribe_in(&editor, window, |this, ed, ev: &EditorEvent, window, cx| match ev {
                EditorEvent::InlineAssist => this.open_inline(window, cx),
                EditorEvent::Changed => { let p = ed.read(cx).path.clone().unwrap_or_default(); this.on_editor_changed(&p, ed, cx); cx.notify(); }
                EditorEvent::ReviewEnded | EditorEvent::Analyzed => cx.notify(),
                EditorEvent::NeedSave => this.save_editor(ed.clone(), cx),
                EditorEvent::Moved => this.on_editor_moved(ed, cx),
                EditorEvent::Cancel => { if this.completion.is_some() || this.hover.is_some() { this.close_popups(cx); } else if this.find_open { this.close_find(window, cx); } }
                _ => {}
            });
            if let Ok(m) = std::fs::metadata(abs) { self.stamps.insert(abs.to_string(), (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len())); }
            self.tabs.push(Tab { path: abs.to_string(), editor: editor.clone(), pinned: false, _sub: sub });
            // 语言服务器的启动（拉起子进程）不能占打开文件的关键路径：等首帧画完再做
            let p = abs.to_string();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(30)).await;
                let _ = this.update(cx, |w, cx| { if let Some(t) = w.tabs.iter().find(|t| t.path == p) { let text = t.editor.read(cx).text(); w.lsp_did_open(&p, &text, cx); } });
            }).detach();
            self.set_active_tab(self.tabs.len() - 1);
            if let Some(root) = self.root.clone() {
                let rel = self.rel(abs);
                let ed = editor.clone();
                cx.spawn(async move |_, cx| {
                    let r = root.to_string_lossy().to_string();
                    let head = cx.background_executor().spawn(async move { git::head_content(&r, &rel) }).await;
                    let _ = ed.update(cx, |e, cx| e.set_head(head, cx));
                }).detach();
            }
        }
        self.selected = Some(abs.to_string());
        let ed = self.active_editor().unwrap();
        if let Some(l) = line { ed.update(cx, |e, cx| e.scroll_to_line(l.saturating_sub(1), cx)); }
        window.focus(&ed.read(cx).focus);
        let rel = self.rel(abs);
        self.set_agent_file(Some(rel), cx);
        cx.notify();
        if perf { crate::editor_element::AFTER_OPEN.store(4, std::sync::atomic::Ordering::Relaxed); stages.push(("其余", t_open.elapsed().as_micros())); eprintln!("[perf] 打开文件（同步部分）{:?}", stages); }
    }

    /// Agent（Claude Code）已经把文件写到磁盘：打开它，以改动前的内容为基线进入审阅（对标 Zed 的事后审阅）。
    /// 用户在这个文件里有未保存的修改时不进入审阅，免得覆盖用户的输入。
    fn review_written_file(&mut self, rel: String, before: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let Ok(abs) = crate::tools::apply_target(&root, &rel) else { return };
        let abs = abs.to_string_lossy().to_string();
        let Ok(now) = std::fs::read_to_string(&abs) else { return };
        self.refresh(cx);
        if let Some(i) = self.tabs.iter().position(|t| t.path == abs) {
            let ed = self.tabs[i].editor.clone();
            ed.update(cx, |e, cx| e.accept_all(cx)); // 上一次的审阅先结束（改动已经在磁盘上）
            if ed.read(cx).is_dirty() { self.toast(format!("「{rel}」有未保存的修改，Agent 的改动没有进入审阅"), true, cx); return; }
            ed.update(cx, |e, cx| { e.reload_from_disk(&now, cx); });
        }
        self.open_file(&abs, None, window, cx);
        if let Ok(m) = std::fs::metadata(&abs) { self.stamps.insert(abs.clone(), (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len())); }
        if let Some(ed) = self.tabs.iter().find(|t| t.path == abs).map(|t| t.editor.clone()) {
            ed.update(cx, |e, cx| { e.review_against(before.unwrap_or_default(), cx); });
        }
        cx.notify();
    }

    fn save_active(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.active_editor() else { return };
        self.save_editor(ed, cx);
    }

    fn save_editor(&mut self, ed: Entity<Editor>, cx: &mut Context<Self>) {
        let (path, text) = ed.read_with(cx, |e, _| (e.path.clone(), e.text()));
        let Some(path) = path else { return };
        match std::fs::write(&path, &text) {
            Ok(()) => {
                ed.update(cx, |e, cx| { e.mark_saved(); cx.notify(); });
                if let Ok(m) = std::fs::metadata(&path) { self.stamps.insert(path.clone(), (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len())); }
                if let Some(Some(c)) = Self::lang_key(&path).and_then(|k| self.lsp.get(k)) { c.notify("textDocument/didSave", serde_json::json!({ "textDocument": { "uri": lsp::path_to_uri(&path) }, "text": text })); }
                self.refresh(cx);
                if let Some(root) = self.root.clone() {
                    let rel = self.rel(&path);
                    let ed2 = ed.clone();
                    cx.spawn(async move |_, cx| {
                        let r = root.to_string_lossy().to_string();
                        let head = cx.background_executor().spawn(async move { git::head_content(&r, &rel) }).await;
                        let _ = ed2.update(cx, |e, cx| e.set_head(head, cx));
                    }).detach();
                }
            }
            Err(e) => self.toast(format!("保存失败：{e}"), true, cx),
        }
    }

    /// 检查点回退（#5）：把 Agent 改过的文件还原到改动前，并写盘；Agent 新建的文件删除。
    /// 已打开的文件在编辑器里是一次可撤销的整体替换（⌘Z 能找回）。
    fn restore_files(&mut self, plan: Vec<(String, crate::checkpoint::Action)>, window: &mut Window, cx: &mut Context<Self>) {
        use crate::checkpoint::Action;
        let Some(root) = self.root.clone() else { return };
        let (mut restored, mut deleted, mut failed) = (0usize, 0usize, vec![]);
        for (rel, action) in plan {
            // 路径来自模型：必须留在项目根内
            let abs = match crate::tools::safe_path(&root, &rel) { Ok(p) => p.to_string_lossy().to_string(), Err(e) => { failed.push(format!("{rel}（{e}）")); continue; } };
            match action {
                Action::Restore(text) => {
                    let tab = self.tabs.iter().position(|t| t.path == abs);
                    if let Some(i) = tab {
                        let ed = self.tabs[i].editor.clone();
                        ed.update(cx, |e, cx| { e.reject_all(cx); e.set_text(&text, cx); });
                    }
                    if let Some(d) = Path::new(&abs).parent() { let _ = std::fs::create_dir_all(d); }
                    match std::fs::write(&abs, &text) {
                        Ok(()) => {
                            if let Some(i) = tab { self.tabs[i].editor.update(cx, |e, cx| { e.mark_saved(); cx.notify(); }); }
                            if let Ok(m) = std::fs::metadata(&abs) { self.stamps.insert(abs.clone(), (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len())); }
                            restored += 1;
                        }
                        Err(e) => failed.push(format!("{rel}（{e}）")),
                    }
                }
                Action::Delete => {
                    if let Some(i) = self.tabs.iter().position(|t| t.path == abs) { self.close_tab_now(i, window, cx); }
                    match std::fs::remove_file(&abs) {
                        Ok(()) => deleted += 1,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => deleted += 1,
                        Err(e) => failed.push(format!("{rel}（{e}）")),
                    }
                }
            }
        }
        self.refresh(cx);
        let mut parts = vec![];
        if restored > 0 { parts.push(format!("已恢复 {restored} 个文件")); }
        if deleted > 0 { parts.push(format!("已删除 {deleted} 个新建的文件")); }
        let mut msg = if parts.is_empty() { "没有需要恢复的文件".to_string() } else { parts.join("，") };
        // 只有还原（编辑器里的整体替换）能 ⌘Z，删除文件不能
        if failed.is_empty() { if restored > 0 { msg.push_str("（编辑器里 ⌘Z 可撤销还原）"); } self.toast(msg, false, cx); }
        else { msg.push_str(&format!("；失败：{}", failed.join("、"))); self.toast(msg, true, cx); }
    }

    /// 关闭标签页；有未保存改动时先确认，避免悄悄丢失
    fn close_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(i) else { return };
        if tab.editor.read(cx).is_dirty() {
            let name = tab.path.rsplit('/').next().unwrap_or(&tab.path).to_string();
            let path = tab.path.clone();
            self.prompt(&format!("「{name}」有未保存的改动，关闭后会丢失"), "", PromptKind::ConfirmClose(path), window, cx);
            return;
        }
        self.close_tab_now(i, window, cx);
    }

    pub fn has_dirty(&self, cx: &App) -> bool { self.tabs.iter().any(|t| t.editor.read(cx).is_dirty()) }

    /// 退出：有未保存改动时先确认
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_dirty(cx) { self.prompt("有文件尚未保存，退出后改动会丢失", "", PromptKind::ConfirmQuit, window, cx); } else { cx.quit(); }
    }

    fn close_tab_now(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tabs.len() { return; }
        let closed = self.tabs.remove(i).path.clone();
        self.lsp_did_close(&closed);
        if self.split {
            if self.left_tab == i || self.right_tab == i { self.split = false; }
            else { if self.left_tab > i { self.left_tab -= 1; } if self.right_tab > i { self.right_tab -= 1; } }
        }
        self.active = if self.tabs.is_empty() { None } else { Some(match self.active { Some(a) if a > i => a - 1, Some(a) if a == i => i.min(self.tabs.len() - 1), Some(a) => a, None => 0 }) };
        if let Some(ed) = self.active_editor() {
            window.focus(&ed.read(cx).focus);
            let rel = self.rel(&self.tabs[self.active.unwrap()].path);
            self.set_agent_file(Some(rel), cx);
        } else {
            self.set_agent_file(None, cx);
            window.focus(&self.focus);
        }
        cx.notify();
    }

    fn apply_code(&mut self, path: Option<String>, code: String, write_through: bool, window: &mut Window, cx: &mut Context<Self>) {
        let abs = match (&path, &self.root) {
            (Some(p), Some(root)) => {
                // 路径来自模型：不能用 .. 逃出项目根，否则会在项目外建目录、写文件
                let abs = match crate::tools::apply_target(root, p) { Ok(a) => a, Err(e) => { self.toast(format!("不能应用到「{p}」：{e}"), true, cx); return; } };
                if !abs.exists() {
                    if let Some(d) = abs.parent() { let _ = std::fs::create_dir_all(d); }
                    if let Err(e) = std::fs::write(&abs, "") { self.toast(format!("无法创建文件：{e}"), true, cx); return; }
                    self.refresh(cx);
                }
                abs.to_string_lossy().to_string()
            }
            _ => match self.active.and_then(|i| self.tabs.get(i)) { Some(t) => t.path.clone(), None => { self.toast("没有可应用的目标文件：先打开一个文件，或让模型给出 path", true, cx); return; } },
        };
        self.open_file(&abs, None, window, cx);
        if let Some(ed) = self.active_editor() {
            ed.update(cx, |e, cx| {
                // 无 path 且有选区：只替换选区
                if path.is_none() && !e.sel.is_empty() {
                    e.begin_review(cx);
                    let (s, l) = (e.sel.start, e.sel.len());
                    e.replace_range_streaming(s, l, &code, cx);
                } else { e.apply_with_review(&code, cx); }
            });
            // 先落盘后审阅（Claude Code 后端，对标 Zed）：Agent 之后读到 / 运行的是新内容；
            // 审阅照常，拒绝时会自动再存一次（EditorEvent::NeedSave）
            if write_through {
                ed.update(cx, |e, _| e.write_through = true);
                self.save_editor(ed, cx);
            }
        }
    }

    // ---------- 搜索 / 查找 ----------

    fn run_search(&mut self, cx: &mut Context<Self>) {
        let q = self.search_input.read(cx).text();
        let Some(root) = self.root.clone() else { return };
        if q.trim().is_empty() { self.search_hits.clear(); cx.notify(); return; }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(160)).await;
            let still = this.update(cx, |w, cx| w.search_input.read(cx).text() == q).unwrap_or(false);
            if !still { return; }
            let q2 = q.clone();
            let hits = cx.background_executor().spawn(async move { tree::search_text(&root, &q2, 600) }).await;
            let _ = this.update(cx, |w, cx| { if w.search_input.read(cx).text() == q { w.search_hits = hits; cx.notify(); } });
        }).detach();
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active.is_none() { return; }
        self.find_open = true;
        self.find_replace = false;
        let sel = self.active_editor().map(|e| e.read(cx).selected_text()).unwrap_or_default();
        if !sel.is_empty() && !sel.contains('\n') { self.find_input.update(cx, |f, cx| f.set_text(&sel, cx)); }
        window.focus(&self.find_input.read(cx).focus);
        cx.notify();
    }

    fn open_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(window, cx);
        self.find_replace = true;
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = false;
        if let Some(e) = self.active_editor() { e.update(cx, |e, cx| e.set_search(None, cx)); window.focus(&e.read(cx).focus); }
        cx.notify();
    }

    // ---------- 浮层 ----------

    fn commands() -> Vec<CommandItem> {
        vec![
            CommandItem { title: "打开文件夹…", keys: "⌘O" }, CommandItem { title: "跳转到文件", keys: "⌘P" }, CommandItem { title: "保存", keys: "⌘S" },
            CommandItem { title: "切换侧栏", keys: "⌘B" }, CommandItem { title: "切换 AI 对话", keys: "⇧⌘A" }, CommandItem { title: "聚焦对话输入框", keys: "⌘L" },
            CommandItem { title: "在项目中搜索", keys: "⇧⌘F" }, CommandItem { title: "查看 Git 改动", keys: "" }, CommandItem { title: "就地改写（Inline Assist）", keys: "⌘K" },
            CommandItem { title: "在文件中查找", keys: "⌘F" }, CommandItem { title: "新建对话", keys: "" }, CommandItem { title: "打开设置", keys: "⌘," },
            CommandItem { title: "切换深色 / 浅色", keys: "" }, CommandItem { title: "关闭当前标签页", keys: "⌘W" }, CommandItem { title: "应用最近的代码块", keys: "⇧⌘↵" }, CommandItem { title: "切换终端", keys: "⌘J" }, CommandItem { title: "跳转到符号", keys: "⇧⌘O" }, CommandItem { title: "跳转到行", keys: "⌃G" }, CommandItem { title: "查看符号大纲", keys: "" }, CommandItem { title: "查找并替换", keys: "⌥⌘F" }, CommandItem { title: "切换自动换行", keys: "⌥Z" }, CommandItem { title: "转到定义", keys: "F12" }, CommandItem { title: "显示悬停信息", keys: "⌘I" }, CommandItem { title: "触发补全", keys: "⌃Space" }, CommandItem { title: "查看问题", keys: "" }, CommandItem { title: "折叠全部", keys: "" }, CommandItem { title: "展开全部", keys: "" }, CommandItem { title: "折叠当前块", keys: "⌥⌘[" }, CommandItem { title: "向右拆分 / 取消拆分", keys: "⌘\\" }, CommandItem { title: "选中下一处相同内容", keys: "⌘D" }, CommandItem { title: "选中全部相同内容", keys: "⇧⌘L" }, CommandItem { title: "恢复 Agent 最近一次改动之前的状态", keys: "" }, CommandItem { title: "选择权限模式（Claude Code）", keys: "⇧Tab" }, CommandItem { title: "选择模型与思考强度（Claude Code）", keys: "⌘⌥/" }, CommandItem { title: "撤销文件移动", keys: "⌘Z" }, CommandItem { title: "向下拆分 / 取消分屏", keys: "⌥⌘S" },
        ]
    }

    fn open_palette(&mut self, mode: PaletteMode, window: &mut Window, cx: &mut Context<Self>) {
        let files = self.files.clone();
        let open: Vec<String> = self.tabs.iter().map(|t| self.rel(&t.path)).collect();
        self.ensure_symbols(cx);
        let syms: Vec<(String, &'static str, usize)> = self.symbols.iter().map(|s| (format!("{}{}", "  ".repeat(s.depth), s.name), s.kind, s.line)).collect();
        let p = cx.new(|cx| Palette::new(mode, files, open, Self::commands(), syms, window, cx));
        let sub = cx.subscribe_in(&p, window, |this, _, ev: &PaletteEvent, window, cx| {
            this.overlay = Overlay::None;
            // 先把焦点还给编辑器 / 工作区，再处理事件（命令可能会再打开别的浮层并抢焦点）
            if let Some(e) = this.active_editor() { window.focus(&e.read(cx).focus); } else { window.focus(&this.focus); }
            match ev {
                PaletteEvent::Close => {}
                PaletteEvent::OpenFile(rel) => { if let Some(r) = this.root.clone() { this.open_file(&r.join(rel).to_string_lossy(), None, window, cx); } }
                PaletteEvent::Command(i) => this.run_command(*i, window, cx),
                PaletteEvent::GotoLine(n) => { if let Some(e) = this.active_editor() { e.update(cx, |e, cx| e.scroll_to_line(*n, cx)); window.focus(&e.read(cx).focus); } }
            }
            cx.notify();
        });
        self._subs.push(sub);
        self.overlay = Overlay::Palette(p);
        cx.notify();
    }

    fn run_command(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        match i {
            0 => self.pick_folder(window, cx),
            1 => self.open_palette(PaletteMode::Files, window, cx),
            2 => self.save_active(cx),
            3 => { self.sidebar = !self.sidebar; cx.notify(); }
            4 => { self.agent_open = !self.agent_open; cx.notify(); }
            5 => self.focus_agent(window, cx),
            6 => { self.sidebar = true; self.side_view = SideView::Search; window.focus(&self.search_input.read(cx).focus); cx.notify(); }
            7 => { self.sidebar = true; self.side_view = SideView::Git; cx.notify(); }
            8 => self.open_inline(window, cx),
            9 => self.open_find(window, cx),
            10 => self.agent.update(cx, |a, cx| a.new_thread(cx)),
            11 => self.open_settings(window, cx),
            12 => self.toggle_theme(window, cx),
            13 => { if let Some(a) = self.active { self.close_tab(a, window, cx); } }
            14 => self.agent.update(cx, |a, cx| a.apply_latest(cx)),
            15 => self.toggle_terminal(window, cx),
            16 => self.open_palette(PaletteMode::Symbols, window, cx),
            17 => self.open_palette(PaletteMode::Line, window, cx),
            18 => { self.sidebar = true; self.side_view = SideView::Outline; cx.notify(); }
            19 => self.open_replace(window, cx),
            20 => { if let Some(e) = self.active_editor() { e.update(cx, |e, cx| e.toggle_wrap(&ToggleWrap, window, cx)); } }
            21 => self.goto_definition(window, cx),
            22 => self.show_hover(cx),
            23 => self.request_completion(true, cx),
            24 => { self.sidebar = true; self.side_view = SideView::Problems; cx.notify(); }
            25 => { if let Some(e) = self.active_editor() { e.update(cx, |e, cx| e.fold_all(cx)); } }
            26 => { if let Some(e) = self.active_editor() { e.update(cx, |e, cx| e.unfold_all(cx)); } }
            27 => { if let Some(e) = self.active_editor() { e.update(cx, |e, cx| e.fold_at_cursor(&FoldAtCursor, window, cx)); } }
            28 => self.toggle_split(cx),
            29 => { if let Some(e) = self.active_editor() { e.update(cx, |e, cx| e.select_next(&SelectNext, window, cx)); } }
            30 => { if let Some(e) = self.active_editor() { e.update(cx, |e, cx| e.select_all_occurrences(&SelectAllOccurrences, window, cx)); } }
            31 => { self.focus_agent(window, cx); self.agent.update(cx, |a, cx| a.restore_latest(cx)); }
            32 => { self.focus_agent(window, cx); self.agent.update(cx, |a, cx| a.toggle_mode_menu(cx)); }
            33 => { self.focus_agent(window, cx); self.agent.update(cx, |a, cx| a.toggle_config_menu(cx)); }
            34 => self.undo_file_move(window, cx),
            35 => self.toggle_split_dir(true, cx),
            _ => {}
        }
    }

    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.root.is_none() { return; }
        self.term_open = !self.term_open;
        if self.term_open {
            if self.terminal.is_none() {
                let cwd = self.root.as_ref().unwrap().to_string_lossy().to_string();
                let t = cx.new(|cx| TerminalView::new(&cwd, cx));
                if let Some(e) = t.read(cx).error.clone() { self.term_open = false; self.toast(format!("无法启动终端：{e}"), true, cx); return; }
                self.terminal = Some(t);
            }
            if let Some(t) = &self.terminal { window.focus(&t.read(cx).focus); }
        } else if let Some(e) = self.active_editor() { window.focus(&e.read(cx).focus); }
        cx.notify();
    }

    fn focus_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agent_open = true;
        self.agent.read(cx).focus_composer(window, cx);
        cx.notify();
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = cx.theme().dark;
        self.settings.theme = if dark { "light".into() } else { "dark".into() };
        let _ = self.settings.save();
        self.apply_theme(window, cx);
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.settings.clone();
        let v = cx.new(|cx| SettingsView::new(s, window, cx));
        let sub = cx.subscribe_in(&v, window, |this, _, ev: &SettingsEvent, window, cx| {
            this.overlay = Overlay::None;
            if let SettingsEvent::Save(s) = ev {
                this.settings = s.clone();
                let _ = s.save();
                let s2 = s.clone();
                this.agent.update(cx, |a, cx| { a.settings = s2; cx.notify(); });
                this.apply_theme(window, cx);
                this.toast("设置已保存", false, cx);
            }
            if let Some(e) = this.active_editor() { window.focus(&e.read(cx).focus); }
            cx.notify();
        });
        self._subs.push(sub);
        self.overlay = Overlay::Settings(v);
        cx.notify();
    }

    fn open_inline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self.active_editor() else { return };
        if self.inline.is_some() { return; }
        let settings = self.settings.clone();
        let ed2 = ed.clone();
        let v = cx.new(|cx| InlineView::new(ed2, settings, window, cx));
        let sub = cx.subscribe_in(&v, window, |this, _, ev: &InlineEvent, window, cx| {
            let InlineEvent::Close = ev;
            this.inline = None;
            if let Some(e) = this.active_editor() { window.focus(&e.read(cx).focus); }
            cx.notify();
        });
        self._subs.push(sub);
        self.inline = Some(v);
        cx.notify();
    }

    fn prompt(&mut self, title: &str, initial: &str, kind: PromptKind, window: &mut Window, cx: &mut Context<Self>) {
        // 重命名：预选文件名主体（不含扩展名），打字直接替换
        let select = match &kind { PromptKind::Rename(path) => Some(crate::tree::rename_selection(initial, Path::new(path).is_dir())), _ => None };
        let v = cx.new(|cx| PromptView::new(title, initial, select, kind, window, cx));
        let sub = cx.subscribe_in(&v, window, |this, _, ev: &PromptEvent, window, cx| {
            this.overlay = Overlay::None;
            if let PromptEvent::Submit(kind, text) = ev { this.finish_prompt(kind.clone(), text.trim().to_string(), window, cx); }
            window.focus(&this.focus);
            cx.notify();
        });
        self._subs.push(sub);
        self.overlay = Overlay::Prompt(v);
        cx.notify();
    }

    fn finish_prompt(&mut self, kind: PromptKind, text: String, window: &mut Window, cx: &mut Context<Self>) {
        match kind {
            PromptKind::NewFile(dir) | PromptKind::NewFolder(dir) if text.is_empty() => { let _ = dir; }
            PromptKind::NewFile(dir) => {
                let p = Path::new(&dir).join(&text);
                if p.exists() { self.toast("已存在同名文件", true, cx); return; }
                if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
                match std::fs::write(&p, "") { Ok(()) => { self.expanded.insert(dir); self.refresh(cx); self.open_file(&p.to_string_lossy(), None, window, cx); } Err(e) => self.toast(e.to_string(), true, cx) }
            }
            PromptKind::NewFolder(dir) => {
                match std::fs::create_dir_all(Path::new(&dir).join(&text)) { Ok(()) => { self.expanded.insert(dir); self.refresh(cx); } Err(e) => self.toast(e.to_string(), true, cx) }
            }
            PromptKind::Rename(old) => {
                if text.is_empty() { return; }
                let new = Path::new(&old).parent().map(|p| p.join(&text)).unwrap_or_default();
                if new.exists() { self.toast("目标已存在", true, cx); return; }
                match std::fs::rename(&old, &new) {
                    Ok(()) => { self.tabs.retain(|t| !(t.path == old || t.path.starts_with(&format!("{old}/")))); self.active = if self.tabs.is_empty() { None } else { Some(0) }; self.refresh(cx); }
                    Err(e) => self.toast(e.to_string(), true, cx),
                }
            }
            PromptKind::ConfirmClose(path) => {
                if let Some(i) = self.tabs.iter().position(|t| t.path == path) { self.close_tab_now(i, window, cx); }
            }
            PromptKind::ConfirmQuit => cx.quit(),
            PromptKind::ConfirmDelete(path) => {
                let p = Path::new(&path);
                let r = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
                match r {
                    Ok(()) => { self.tabs.retain(|t| !(t.path == path || t.path.starts_with(&format!("{path}/")))); self.active = if self.tabs.is_empty() { None } else { Some(0) }; self.refresh(cx); }
                    Err(e) => self.toast(e.to_string(), true, cx),
                }
            }
        }
    }

    // ---------- 拖放（#15；对标 Zed commit 72ff4e05，细节见 dnd.rs 头注释） ----------

    fn clear_drag_ui(&mut self) { self.drop_hint = None; self.hover_expand = None; }

    /// 当前该显示的落点提示；拖动已结束（松手在窗口外 / 被取消）时一律不显示，避免残留
    fn hint(&self, cx: &App) -> Option<&DropHint> { if cx.has_active_drag() { self.drop_hint.as_ref() } else { None } }

    /// 拖动经过文件树：`row` 是经过的那一行（`None` = 树的空白处，落点是根目录），`src` 是被拖的文件路径（Finder 拖入时为 `None`）。
    /// 更新落点提示；悬停在折叠的文件夹上 500ms 自动展开（Zed 同）。
    fn tree_drag_over(&mut self, row: Option<(&str, bool)>, src: Option<&str>, inside: bool, cx: &mut Context<Self>) {
        let Some(root) = self.root.as_ref().map(|r| r.to_string_lossy().to_string()) else { return };
        if !inside {
            if matches!(self.drop_hint, Some(DropHint::TreeDir(_))) { self.drop_hint = None; self.hover_expand = None; cx.notify(); }
            return;
        }
        let (target, is_dir) = row.map(|(p, d)| (p.to_string(), d)).unwrap_or((root, true));
        let dest = match src { Some(s) => dnd::drop_highlight(s, &target, is_dir), None => Some(dnd::dest_dir(&target, is_dir)) };
        let hint = dest.map(DropHint::TreeDir);
        if self.drop_hint != hint { self.drop_hint = hint; cx.notify(); }
        if row.is_none() { return; }
        match row.filter(|(p, d)| *d && !self.expanded.contains(*p)).map(|(p, _)| p.to_string()) {
            Some(path) => {
                if self.hover_expand.as_ref().map(|h| &h.0) != Some(&path) {
                    self.hover_seq += 1;
                    let seq = self.hover_seq;
                    self.hover_expand = Some((path.clone(), seq));
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(500)).await;
                        let _ = this.update(cx, |w, cx| {
                            if w.hover_expand == Some((path.clone(), seq)) && cx.has_active_drag() {
                                w.hover_expand = None;
                                w.expanded.insert(path);
                                w.refresh(cx);
                            }
                        });
                    }).detach();
                }
            }
            None => self.hover_expand = None,
        }
    }

    /// 重命名 / 移动磁盘上的 `from` → `to`，并让界面跟上：受影响的标签用新路径重新打开、展开状态和选中项改写。
    /// 有未保存修改的受影响标签会拒绝（移走后保存就写到旧路径去了）。调用方负责 `refresh`。
    fn apply_rename(&mut self, from: &str, to: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let affected: Vec<usize> = (0..self.tabs.len()).filter(|&i| dnd::is_under(&self.tabs[i].path, from)).collect();
        if let Some(&i) = affected.iter().find(|&&i| self.tabs[i].editor.read(cx).is_dirty()) {
            let name = self.tabs[i].path.rsplit('/').next().unwrap_or("").to_string();
            return Err(format!("「{name}」有未保存的修改，先保存再移动"));
        }
        if let Some(parent) = Path::new(to).parent() { std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目标目录：{e}"))?; }
        std::fs::rename(from, to).map_err(|e| format!("移动失败：{e}"))?;
        let active_path = self.active.and_then(|a| self.tabs.get(a)).map(|t| t.path.clone());
        let reopen: Vec<String> = affected.iter().filter_map(|&i| dnd::rewrite_path(&self.tabs[i].path, from, to)).collect();
        for &i in affected.iter().rev() { self.close_tab_now(i, window, cx); }
        for p in &reopen { self.open_file(p, None, window, cx); }
        if let Some(a) = active_path {
            let a = dnd::rewrite_path(&a, from, to).unwrap_or(a);
            if self.tabs.iter().any(|t| t.path == a) { self.open_file(&a, None, window, cx); }
        }
        self.expanded = dnd::rewrite_set(&self.expanded, from, to);
        self.selected = self.selected.take().map(|s| dnd::rewrite_path(&s, from, to).unwrap_or(s));
        Ok(())
    }

    /// 文件树里把 `src` 拖到 `target` 上松手：文件夹就放进去，文件就放进它所在的目录；失败有提示，成功可 ⌘Z 撤销。
    fn move_entry(&mut self, src: &str, target: &str, target_is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_drag_ui();
        cx.notify();
        let plan = match dnd::plan_move(src, target, target_is_dir, |p| Path::new(p).exists()) {
            Ok(Some(m)) => m,
            Ok(None) => return,
            Err(e) => { self.toast(e.message(), true, cx); return; }
        };
        if let Err(msg) = self.apply_rename(&plan.from, &plan.to, window, cx) { self.toast(msg, true, cx); return; }
        self.expanded.insert(dnd::dest_dir(target, target_is_dir));
        self.selected = Some(plan.to.clone());
        let name = plan.to.rsplit('/').next().unwrap_or("").to_string();
        self.move_history.record(plan);
        self.refresh(cx);
        // 焦点回到工作区：编辑器 / 输入框不在焦点上时，⌘Z 才是「撤销文件移动」
        window.focus(&self.focus);
        self.toast(format!("已移动「{name}」· ⌘Z 撤销"), false, cx);
    }

    fn undo_file_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inv) = self.move_history.last_inverse() else { self.toast("没有可撤销的文件移动", false, cx); return };
        // inv.from = 现在所在的位置；inv.to = 原来的位置
        if !Path::new(&inv.from).exists() { self.move_history.pop(); self.toast("文件已不在移动后的位置，无法撤销", true, cx); return; }
        if Path::new(&inv.to).exists() { self.toast("原位置已有同名项，无法撤销", true, cx); return; }
        if let Err(msg) = self.apply_rename(&inv.from, &inv.to, window, cx) { self.toast(msg.replacen("移动失败", "撤销失败", 1), true, cx); return; }
        self.move_history.pop();
        if let Some(parent) = Path::new(&inv.to).parent() { self.expanded.insert(parent.to_string_lossy().to_string()); }
        self.selected = Some(inv.to.clone());
        self.refresh(cx);
        let name = inv.to.rsplit('/').next().unwrap_or("").to_string();
        self.toast(format!("已撤销，「{name}」回到原位置"), false, cx);
    }

    fn pinned_count(&self) -> usize { self.tabs.iter().filter(|t| t.pinned).count() }

    /// 挪动标签并修正激活 / 分屏下标（不改变激活的是谁）
    fn reorder_tabs(&mut self, from: usize, to: usize) {
        dnd::reorder(&mut self.tabs, from, to);
        self.active = self.active.map(|a| dnd::remap_index(a, from, to));
        self.left_tab = dnd::remap_index(self.left_tab, from, to);
        self.right_tab = dnd::remap_index(self.right_tab, from, to);
    }

    // ---------- 标签页右键菜单（#16，对标 Zed pane.rs 的 deploy_tab_context_menu）----------

    fn tab_infos(&self, cx: &App) -> Vec<TabInfo> {
        self.tabs.iter().map(|t| { let e = t.editor.read(cx); TabInfo { pinned: t.pinned, dirty: e.is_dirty() || e.in_review() } }).collect()
    }

    /// 批量关闭：固定标签不动；有未保存修改的跳过并提示个数（不弹确认，免得一次弹一串）
    fn close_many(&mut self, kind: CloseKind, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (to_close, skipped) = tabmenu::close_plan(kind, ix, &self.tab_infos(cx));
        for &i in to_close.iter().rev() { self.close_tab_now(i, window, cx); }
        if skipped > 0 { self.toast(format!("{skipped} 个有未保存修改的标签没有关闭"), true, cx); }
        cx.notify();
    }

    fn toggle_pin(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else { return };
        let count = self.pinned_count();
        let to = if tab.pinned { tabmenu::unpin_target(count) } else { tabmenu::pin_target(count) };
        self.tabs[ix].pinned = !self.tabs[ix].pinned;
        if ix != to { self.reorder_tabs(ix, to); }
        cx.notify();
    }

    fn copy_text(&mut self, text: String, what: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast(format!("已复制{what}"), false, cx);
    }

    /// 在文件树里定位：展开上级目录、切到文件视图、选中并滚到可见
    fn reveal_in_tree(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(root) = self.root.as_ref().map(|r| r.to_string_lossy().to_string()) else { return };
        if tabmenu::relative_to(&root, path).is_none() { self.toast("这个文件不在当前项目里", true, cx); return; }
        for d in tabmenu::dirs_to_expand(&root, path) { self.expanded.insert(d); }
        self.sidebar = true;
        self.side_view = SideView::Files;
        self.selected = Some(path.to_string());
        self.refresh(cx);
        if let Some(i) = self.rows.iter().position(|r| r.path == path) { self.tree_scroll.scroll_to_item(i, ScrollStrategy::Center); }
        cx.notify();
    }

    fn tab_menu_view(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.tab_menu.as_ref()?;
        let ix = m.ix;
        let tab = self.tabs.get(ix)?;
        let t = cx.theme().clone();
        let infos = self.tab_infos(cx);
        let can = |k: CloseKind| !tabmenu::close_candidates(k, ix, &infos).is_empty();
        let root = self.root.as_ref().map(|r| r.to_string_lossy().to_string()).unwrap_or_default();
        let in_project = tabmenu::relative_to(&root, &tab.path).is_some();
        let can_split = self.split || self.tabs.len() >= 2;
        // (id, 文字, 可用)；id 为空串表示分隔线
        let items: Vec<(&'static str, String, bool)> = vec![
            ("close", "关闭".into(), true),
            ("others", "关闭其他".into(), can(CloseKind::Others)),
            ("left", "关闭左侧".into(), can(CloseKind::Left)),
            ("right", "关闭右侧".into(), can(CloseKind::Right)),
            ("clean", "关闭已保存的".into(), can(CloseKind::Clean)),
            ("all", "关闭全部".into(), can(CloseKind::All)),
            ("", String::new(), true),
            ("copy", "复制路径".into(), true),
            ("copy-rel", "复制相对路径".into(), in_project),
            ("finder", "在访达中显示".into(), true),
            ("tree", "在文件树中定位".into(), in_project),
            ("", String::new(), true),
            ("split", if self.split { "取消分屏".into() } else { "拆分到右侧".into() }, can_split),
            ("split-down", "拆分到下方".into(), !self.split && self.tabs.len() >= 2),
            ("pin", if tab.pinned { "取消固定".into() } else { "固定标签".into() }, true),
        ];
        let w = 190.;
        let h = items.iter().map(|(id, _, _)| if id.is_empty() { 11. } else { 28. }).sum::<f32>() + 10.;
        let vp = window.viewport_size();
        let x = m.pos.x.min(vp.width - px(w + 8.)).max(px(4.));
        let y = m.pos.y.min(vp.height - px(h + 8.)).max(px(4.));
        let path = tab.path.clone();
        Some(
            div().absolute().inset_0().id("tabctx-scrim").occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.tab_menu = None; cx.notify(); }))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| { this.tab_menu = None; cx.notify(); }))
                .child(
                    div().id("tabctx").absolute().left(x).top(y).w(px(w)).p(px(5.)).rounded(px(11.)).bg(t.elev).border_1().border_color(t.border_strong)
                        .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.45), offset: point(px(0.), px(10.)), blur_radius: px(28.), spread_radius: px(0.) }])
                        .children(items.into_iter().enumerate().map(|(n, (id, label, enabled))| {
                            if id.is_empty() { return div().h(px(11.)).flex().items_center().child(div().h(px(1.)).w_full().bg(t.border)).into_any_element(); }
                            let path = path.clone();
                            div().id(("tabctx-item", n)).h(px(28.)).px(px(10.)).flex().items_center().rounded(px(7.)).child(label.clone())
                                .when(enabled, |d| d.cursor_pointer().text_color(t.text).hover(|s| s.bg(t.hover)))
                                .when(!enabled, |d| d.text_color(t.faint))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    if !enabled { return; }
                                    this.tab_menu = None;
                                    match id {
                                        "close" => this.close_tab(ix, window, cx),
                                        "others" => this.close_many(CloseKind::Others, ix, window, cx),
                                        "left" => this.close_many(CloseKind::Left, ix, window, cx),
                                        "right" => this.close_many(CloseKind::Right, ix, window, cx),
                                        "clean" => this.close_many(CloseKind::Clean, ix, window, cx),
                                        "all" => this.close_many(CloseKind::All, ix, window, cx),
                                        "copy" => this.copy_text(path.clone(), "路径", cx),
                                        "copy-rel" => { let root = this.root.as_ref().map(|r| r.to_string_lossy().to_string()).unwrap_or_default(); if let Some(r) = tabmenu::relative_to(&root, &path) { this.copy_text(r, "相对路径", cx); } }
                                        "finder" => { let _ = std::process::Command::new("open").arg("-R").arg(&path).spawn(); }
                                        "tree" => this.reveal_in_tree(&path, cx),
                                        "split" => if this.split { this.split = false; } else { this.split_with(ix, dnd::Side::Right, window, cx); },
                                        "split-down" => this.split_with(ix, dnd::Side::Bottom, window, cx),
                                        _ => this.toggle_pin(ix, cx),
                                    }
                                    cx.notify();
                                }))
                                .into_any_element()
                        })),
                )
                .into_any_element(),
        )
    }

    /// 标签页拖动重排：把 `from` 位置的标签移到 `to`，并修正激活 / 分屏下标；拖完激活它（Zed 同）
    fn move_tab(&mut self, from: usize, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_drag_ui();
        if from >= self.tabs.len() || to >= self.tabs.len() { cx.notify(); return; }
        // 固定标签只能在固定区里换位置，未固定的不能越过固定区（#16）
        let to = tabmenu::clamp_to_group(from, to, self.pinned_count());
        if from == to { cx.notify(); return; }
        self.reorder_tabs(from, to);
        let path = self.tabs[to].path.clone();
        self.open_file(&path, None, window, cx);
        cx.notify();
    }

    /// 标签拖到编辑区边缘松手：把它放到那一侧的窗格，另一侧放另一个标签（优先最近用的）
    fn split_with(&mut self, ix: usize, side: dnd::Side, window: &mut Window, cx: &mut Context<Self>) {
        let Some(other) = self.active.filter(|&a| a != ix).or_else(|| (0..self.tabs.len()).rev().find(|&i| i != ix)) else { return };
        self.split = true;
        // 被拖的标签：左 / 上 → 第一个窗格；右 / 下 → 第二个窗格
        if side.dragged_first() { self.left_tab = ix; self.right_tab = other; } else { self.left_tab = other; self.right_tab = ix; }
        self.split_down = side.is_vertical();
        self.focus_right = !side.dragged_first();
        self.active = Some(ix);
        let rel = self.rel(&self.tabs[ix].path);
        self.set_agent_file(Some(rel), cx);
        let ed = self.tabs[ix].editor.clone();
        window.focus(&ed.read(cx).focus);
        cx.notify();
    }

    fn drop_tab_in_editor(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let hint = self.drop_hint.take();
        self.hover_expand = None;
        if ix >= self.tabs.len() { cx.notify(); return; }
        match hint {
            Some(DropHint::Split(side)) if !self.split && self.tabs.len() >= 2 => self.split_with(ix, side, window, cx),
            _ => { let p = self.tabs[ix].path.clone(); self.open_file(&p, None, window, cx); cx.notify(); }
        }
    }

    /// 标签拖动经过编辑区：靠近左 / 右边缘时提示「松手分屏」
    fn editor_drag_over(&mut self, bounds: Bounds<Pixels>, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let mine = matches!(self.drop_hint, Some(DropHint::Split(_)));
        if !bounds.contains(&pos) { if mine { self.drop_hint = None; cx.notify(); } return; }
        let hint = if !self.split && self.tabs.len() >= 2 {
            dnd::split_zone(f32::from(pos.x - bounds.left()), f32::from(pos.y - bounds.top()), f32::from(bounds.size.width), f32::from(bounds.size.height), 0.2).map(DropHint::Split)
        } else { None };
        if self.drop_hint != hint { self.drop_hint = hint; cx.notify(); }
    }

    /// 拖入 / 拖动的文件经过中间区域：提示「松手打开」
    fn center_drag_over(&mut self, show: bool, bounds: Bounds<Pixels>, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let mine = matches!(self.drop_hint, Some(DropHint::OpenFiles));
        let want = show && bounds.contains(&pos);
        if want && !mine { self.drop_hint = Some(DropHint::OpenFiles); cx.notify(); }
        else if !want && mine { self.drop_hint = None; cx.notify(); }
    }

    fn open_dragged_entry(&mut self, d: &DragEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_drag_ui();
        if !d.is_dir { self.open_file(&d.path, None, window, cx); }
        cx.notify();
    }

    /// Finder 拖入窗口（编辑区 / 标签栏 / 欢迎页）：文件在标签页里打开；没有项目时拖入单个文件夹就当项目打开
    fn open_external(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_drag_ui();
        cx.notify();
        let plan = dnd::external_plan(&paths);
        if plan.files.is_empty() && plan.dirs.is_empty() { self.toast("拖入的项目不存在", true, cx); return; }
        if self.root.is_none() {
            if plan.files.is_empty() && plan.dirs.len() == 1 { self.open_root(plan.dirs[0].clone(), window, cx); }
            else { self.toast("先用 ⌘O 打开一个文件夹，再拖文件进来", true, cx); }
            return;
        }
        const MAX: usize = 20;
        for f in plan.files.iter().take(MAX) { self.open_file(&f.to_string_lossy(), None, window, cx); }
        if plan.files.len() > MAX { self.toast(format!("一次最多打开 {MAX} 个文件，已打开前 {MAX} 个"), true, cx); }
        else if !plan.dirs.is_empty() { self.toast("文件夹没有打开：一次只能打开一个项目（⌘O 切换），或拖到左侧文件树里复制进来", true, cx); }
    }

    /// Finder 拖到文件树：复制进目标目录（Zed 同）；同名的跳过并提示，只复制了一个文件就顺手打开
    fn drop_external_on_tree(&mut self, paths: Vec<PathBuf>, target: &str, target_is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_drag_ui();
        cx.notify();
        let plan = dnd::external_plan(&paths);
        if plan.files.is_empty() && plan.dirs.is_empty() { self.toast("拖入的项目不存在", true, cx); return; }
        let dir = dnd::dest_dir(target, target_is_dir);
        let (mut copied, mut skipped, mut failed): (Vec<PathBuf>, Vec<String>, Vec<String>) = (vec![], vec![], vec![]);
        for p in plan.files.iter().chain(plan.dirs.iter()) {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            match dnd::copy_into(p, Path::new(&dir)) {
                Ok(n) => copied.push(n),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => skipped.push(name),
                Err(e) => failed.push(format!("{name}：{e}")),
            }
        }
        self.expanded.insert(dir.clone());
        self.refresh(cx);
        if copied.len() == 1 && copied[0].is_file() && skipped.is_empty() && failed.is_empty() { self.open_file(&copied[0].to_string_lossy(), None, window, cx); }
        let dir_name = dir.rsplit('/').next().unwrap_or("").to_string();
        if let Some(f) = failed.first() { self.toast(format!("复制失败：{f}"), true, cx); }
        else if !skipped.is_empty() { self.toast(format!("已复制 {} 项；「{}」已存在，已跳过", copied.len(), skipped.join("」「")), true, cx); }
        else { self.toast(format!("已复制 {} 项到「{dir_name}」", copied.len()), false, cx); }
    }

    /// 编辑区外包一层：标签拖到左 / 右边缘时画「松手分屏」的半边提示，并处理松手
    fn editor_zone(&self, body: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let split = match self.hint(cx) { Some(DropHint::Split(side)) => Some(*side), _ => None };
        div().id("editor-zone").flex_1().min_h_0().flex().flex_col().relative()
            .on_drag_move::<DragTab>(cx.listener(|this, ev: &DragMoveEvent<DragTab>, _, cx| this.editor_drag_over(ev.bounds, ev.event.position, cx)))
            .on_drop::<DragTab>(cx.listener(|this, d: &DragTab, window, cx| this.drop_tab_in_editor(d.ix, window, cx)))
            .child(body)
            .children(split.map(|side| {
                // 新窗格会占的那一半：左 / 右半边，或上 / 下半边
                let d = div().absolute().rounded(px(6.)).bg(t.accent_soft).border_2().border_color(t.accent_line);
                match side {
                    dnd::Side::Left => d.top_0().bottom_0().left_0().w(relative(0.5)),
                    dnd::Side::Right => d.top_0().bottom_0().right_0().w(relative(0.5)),
                    dnd::Side::Top => d.left_0().right_0().top_0().h(relative(0.5)),
                    dnd::Side::Bottom => d.left_0().right_0().bottom_0().h(relative(0.5)),
                }
            }))
            .into_any_element()
    }

    /// 中间区域外包一层：Finder 拖入 / 文件树里拖出的文件松手即打开；拖动途中整块高亮
    fn center_drop(&self, center: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let open = matches!(self.hint(cx), Some(DropHint::OpenFiles));
        let label = if self.root.is_none() { "松手打开文件夹" } else { "松手打开文件" };
        div().id("center-drop").flex_1().min_w_0().flex().relative()
            .on_drag_move::<ExternalPaths>(cx.listener(|this, ev: &DragMoveEvent<ExternalPaths>, _, cx| this.center_drag_over(true, ev.bounds, ev.event.position, cx)))
            .on_drag_move::<DragEntry>(cx.listener(|this, ev: &DragMoveEvent<DragEntry>, _, cx| { let file = !ev.drag(cx).is_dir; this.center_drag_over(file, ev.bounds, ev.event.position, cx) }))
            .on_drop::<ExternalPaths>(cx.listener(|this, e: &ExternalPaths, window, cx| this.open_external(e.paths().to_vec(), window, cx)))
            .on_drop::<DragEntry>(cx.listener(|this, d: &DragEntry, window, cx| this.open_dragged_entry(d, window, cx)))
            .child(center)
            .when(open, |d| d.child(
                div().absolute().top(px(6.)).bottom(px(6.)).left(px(6.)).right(px(6.)).rounded(px(10.)).bg(t.accent_soft).border_2().border_color(t.accent_line)
                    .flex().items_center().justify_center().text_color(t.accent).font_weight(FontWeight::SEMIBOLD).child(label)))
            .into_any_element()
    }

    // ---------- 渲染：各部分 ----------

    fn titlebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let name = self.root.as_ref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Quill".into());
        let file = self.active.and_then(|i| self.tabs.get(i)).map(|t| self.rel(&t.path));
        div().h(px(44.)).flex_none().flex().items_center().gap(px(10.)).pl(px(84.)).pr(px(12.)).bg(t.panel).border_b_1().border_color(t.border).window_control_area(WindowControlArea::Drag)
            .child(icon_button("tb-side", "sidebar", self.sidebar, cx).on_click(cx.listener(|this, _, _, cx| { this.sidebar = !this.sidebar; this.save_layout(); cx.notify(); })))
            .child(div().flex().gap(px(6.)).text_color(t.dim).max_w(px(300.)).truncate().child(div().font_weight(FontWeight::SEMIBOLD).text_color(t.text).child(name)).when_some(file, |d, f| d.child(format!("· {f}"))))
            .child(div().flex_1())
            .child(
                div().id("pill").h(px(28.)).w(px(360.)).px(px(12.)).flex().items_center().gap(px(8.)).rounded(px(9.)).bg(t.hover).border_1().border_color(t.border).text_color(t.faint).cursor_pointer()
                    .hover(|s| s.bg(t.press).border_color(t.border_strong).text_color(t.dim))
                    .on_click(cx.listener(|this, _, window, cx| this.open_palette(PaletteMode::Files, window, cx)))
                    .child(icon("search", 14., t.faint)).child("搜索文件、运行命令").child(div().flex_1()).child(kbd("⌘P", cx)),
            )
            .child(div().flex_1())
            .child(icon_button("tb-term", "terminal", self.term_open, cx).on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx))))
            .child(icon_button("tb-agent", "agent", self.agent_open, cx).on_click(cx.listener(|this, _, _, cx| { this.agent_open = !this.agent_open; this.save_layout(); cx.notify(); })))
            .child(icon_button("tb-set", "settings", false, cx).on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))))
    }

    fn sidebar_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let tabs = [(SideView::Files, "文件"), (SideView::Search, "搜索"), (SideView::Git, "改动"), (SideView::Outline, "大纲"), (SideView::Problems, "问题")];
        let nchanges = self.changes.len();
        div().size_full().flex().flex_col()
            .child(div().flex().gap(px(2.)).px(px(10.)).pt(px(8.)).pb(px(6.)).children(tabs.iter().map(|(v, label)| {
                let on = self.side_view == *v;
                let v = *v;
                div().id(*label).px(px(10.)).h(px(26.)).flex().items_center().gap(px(5.)).rounded(px(7.)).cursor_pointer().text_color(if on { t.text } else { t.dim }).font_weight(FontWeight::MEDIUM)
                    .when(on, |d| d.bg(t.press)).hover(|s| s.bg(t.hover))
                    .on_click(cx.listener(move |this, _, window, cx| { this.side_view = v; if v == SideView::Search { window.focus(&this.search_input.read(cx).focus); } cx.notify(); }))
                    .child(*label).when(v == SideView::Git && nchanges > 0, |d| d.child(div().text_size(px(10.)).text_color(t.accent).child(nchanges.to_string())))
            })))
            .child(match self.side_view {
                SideView::Files => self.file_tree(cx).into_any_element(),
                SideView::Search => self.search_panel(cx).into_any_element(),
                SideView::Git => self.git_panel(cx).into_any_element(),
                SideView::Outline => self.outline_panel(cx).into_any_element(),
                SideView::Problems => self.problems_panel(cx).into_any_element(),
            })
    }

    fn file_tree(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let n = self.rows.len();
        let root = self.root.as_ref().map(|r| r.to_string_lossy().to_string()).unwrap_or_default();
        let root_hint = matches!(self.hint(cx), Some(DropHint::TreeDir(d)) if *d == root);
        let inner = if n == 0 {
            div().p(px(24.)).text_color(t.faint).flex().justify_center().child("空文件夹").into_any_element()
        } else {
            uniform_list("tree", n, cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                let t = cx.theme().clone();
                let root = this.root.as_ref().map(|r| r.to_string_lossy().to_string()).unwrap_or_default();
                // 拖动中要高亮的目录（根目录由外层整块高亮，行里不重复）
                let hint_dir = match this.hint(cx) { Some(DropHint::TreeDir(d)) if *d != root => Some(d.clone()), _ => None };
                range.map(|ix| {
                    let row = this.rows[ix].clone();
                    let sel = this.selected.as_deref() == Some(row.path.as_str());
                    let in_hint = hint_dir.as_deref().is_some_and(|d| dnd::is_under(&row.path, d));
                    let rel = this.rel(&row.path);
                    let st = this.changes.iter().find(|c| c.path == rel || (row.is_dir && c.path.starts_with(&format!("{rel}/")))).map(|c| c.status);
                    let (p1, p2, p3) = (row.path.clone(), row.path.clone(), row.path.clone());
                    let (p4, p5, p6) = (row.path.clone(), row.path.clone(), row.path.clone());
                    let is_dir = row.is_dir;
                    // 外层撑满侧栏宽度并留 6px 边距；行本身 w_full，点击区域和选中高亮才是整行（以前只有文字那么宽）
                    div().w_full().px(px(6.)).child(div().id(("row", ix)).h(px(26.)).w_full().pl(px(6. + row.depth as f32 * 14.)).pr(px(8.)).flex().items_center().gap(px(6.)).rounded(px(6.)).cursor_pointer()
                        .text_color(if sel { t.text } else { t.dim }).when(sel, |d| d.bg(t.accent_soft)).when(in_hint, |d| d.bg(t.accent_soft)).hover(|s| s.bg(t.hover).text_color(t.text))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if is_dir { if !this.expanded.remove(&p1) { this.expanded.insert(p1.clone()); } this.selected = Some(p1.clone()); this.refresh(cx); }
                            else { this.open_file(&p1, None, window, cx); }
                        }))
                        .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| { this.menu = Some(ContextMenu { pos: ev.position, path: p2.clone(), is_dir }); this.selected = Some(p3.clone()); cx.notify(); }))
                        // 拖动（#15）：幽灵预览 + 落点高亮 + 松手移动 / 复制
                        .on_drag(DragEntry { path: row.path.clone(), name: row.name.clone(), is_dir }, |d, off, _, cx| cx.new(|_| Ghost { name: d.name.clone(), is_dir: d.is_dir, offset: off }))
                        .on_drag_move::<DragEntry>(cx.listener(move |this, ev: &DragMoveEvent<DragEntry>, _, cx| {
                            if !ev.bounds.contains(&ev.event.position) { return; }
                            let src = ev.drag(cx).path.clone();
                            this.tree_drag_over(Some((&p4, is_dir)), Some(&src), true, cx);
                        }))
                        .on_drag_move::<ExternalPaths>(cx.listener(move |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                            if !ev.bounds.contains(&ev.event.position) { return; }
                            this.tree_drag_over(Some((&p5, is_dir)), None, true, cx);
                        }))
                        .on_drop::<DragEntry>(cx.listener(move |this, d: &DragEntry, window, cx| this.move_entry(&d.path, &p6, is_dir, window, cx)))
                        .on_drop::<ExternalPaths>(cx.listener({ let p = row.path.clone(); move |this, e: &ExternalPaths, window, cx| this.drop_external_on_tree(e.paths().to_vec(), &p, is_dir, window, cx) }))
                        .child(div().w(px(12.)).flex_none().when(row.is_dir, |d| d.child(icon("chevron", 10., t.faint).when(row.expanded, |s| s.with_transformation(Transformation::rotate(percentage(0.25)))))))
                        .child(if row.is_dir { icon("folder", 14., t.dim).into_any_element() } else { file_icon(&row.name, cx).into_any_element() })
                        .child({
                            // 名字可用宽度 = 侧栏宽 - 两侧外边距 12 - 左内边距（含层级缩进）- 右内边距 8 - 箭头 12 - 图标 14 - 间距 - 状态标记
                            let avail = this.side_w - 12.0 - (6.0 + row.depth as f32 * 14.0) - 8.0 - 12.0 - 14.0 - 6.0 * if st.is_some() { 3.0 } else { 2.0 } - if st.is_some() { 12.0 } else { 0.0 } - 2.0;
                            div().flex_1().min_w_0().truncate().child(ellipsize(&row.name, avail, |t| ui_text_width(window, t, 13.0)))
                        })
                        .when_some(st, |d, s| d.child(div().text_size(px(10.)).font_family(MONO_FONT).font_weight(FontWeight::BOLD).text_color(match s { 'D' => t.del, 'M' => t.modified, _ => t.add }).child(if s == '?' { "U".to_string() } else { s.to_string() }))))
                }).collect::<Vec<_>>()
            })).track_scroll(self.tree_scroll.clone()).flex_1().pb(px(10.)).into_any_element()
        };
        // 外层：树的空白处就是「根目录」落点；拖动离开整棵树时清掉提示
        div().id("tree-drop").flex_1().min_h_0().flex().flex_col().when(root_hint, |d| d.bg(t.accent_soft))
            .on_drag_move::<DragEntry>(cx.listener(|this, ev: &DragMoveEvent<DragEntry>, _, cx| {
                let src = ev.drag(cx).path.clone();
                this.tree_drag_over(None, Some(&src), ev.bounds.contains(&ev.event.position), cx);
            }))
            .on_drag_move::<ExternalPaths>(cx.listener(|this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                this.tree_drag_over(None, None, ev.bounds.contains(&ev.event.position), cx);
            }))
            .on_drop::<DragEntry>(cx.listener(|this, d: &DragEntry, window, cx| {
                let Some(root) = this.root.as_ref().map(|r| r.to_string_lossy().to_string()) else { return };
                this.move_entry(&d.path, &root, true, window, cx)
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, e: &ExternalPaths, window, cx| {
                let Some(root) = this.root.as_ref().map(|r| r.to_string_lossy().to_string()) else { return };
                this.drop_external_on_tree(e.paths().to_vec(), &root, true, window, cx)
            }))
            .child(inner)
    }

    fn search_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let n = self.search_hits.len();
        div().flex_1().min_h_0().flex().flex_col()
            .child(div().px(px(10.)).pb(px(8.)).child(div().h(px(30.)).px(px(10.)).flex().items_center().rounded(px(8.)).bg(t.elev).border_1().border_color(t.border).child(div().flex_1().child(self.search_input.clone()))))
            .child(if n == 0 {
                let q = self.search_input.read(cx).text();
                div().p(px(20.)).text_color(t.faint).flex().justify_center().child(if q.is_empty() { "输入关键字开始搜索" } else { "没有结果" }).into_any_element()
            } else {
                uniform_list("search-hits", n, cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                    let t = cx.theme().clone();
                    range.map(|ix| {
                        let h = this.search_hits[ix].clone();
                        let (path, line) = (h.path.clone(), h.line);
                        div().id(("hit", ix)).h(px(40.)).mx(px(6.)).px(px(10.)).flex().flex_col().justify_center().rounded(px(6.)).cursor_pointer().hover(|s| s.bg(t.hover))
                            .on_click(cx.listener(move |this, _, window, cx| { if let Some(r) = this.root.clone() { this.open_file(&r.join(&path).to_string_lossy(), Some(line), window, cx); } }))
                            .child(div().flex().gap(px(6.)).text_size(px(12.)).child(div().font_weight(FontWeight::MEDIUM).text_color(t.text).child(h.path.rsplit('/').next().unwrap_or(&h.path).to_string())).child(div().text_color(t.faint).truncate().child(format!(":{}  {}", h.line, h.path))))
                            .child({
                                // 命中行文字：侧栏宽减外边距 12、内边距 20；放不下加省略号
                                let shown = ellipsize(h.text.trim(), this.side_w - 12.0 - 20.0 - 2.0, |x| crate::ui::text_width(window, MONO_FONT, x, 11.5));
                                div().font_family(MONO_FONT).text_size(px(11.5)).text_color(t.dim).truncate().child(shown)
                            })
                    }).collect::<Vec<_>>()
                })).track_scroll(self.search_scroll.clone()).flex_1().into_any_element()
            })
    }

    fn outline_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        self.ensure_symbols(cx);
        let n = self.symbols.len();
        if n == 0 { return div().p(px(24.)).text_color(t.faint).flex().justify_center().child(if self.active.is_none() { "先打开一个文件" } else { "这个文件没有可识别的符号" }).into_any_element(); }
        uniform_list("outline", n, cx.processor(|this, range: std::ops::Range<usize>, _w, cx| {
            let t = cx.theme().clone();
            range.map(|ix| {
                let s = this.symbols[ix].clone();
                let line = s.line;
                let col = match s.kind { "fn" => t.syntax(syntax::Kind::Function), "struct" | "class" | "interface" | "enum" | "trait" | "type" => t.syntax(syntax::Kind::Type), _ => t.dim };
                div().id(("sym", ix)).h(px(26.)).mx(px(6.)).pl(px(8. + s.depth as f32 * 14.)).pr(px(8.)).flex().items_center().gap(px(8.)).rounded(px(6.)).cursor_pointer().text_color(t.dim).hover(|st| st.bg(t.hover).text_color(t.text))
                    .on_click(cx.listener(move |this, _, window, cx| { if let Some(e) = this.active_editor() { e.update(cx, |e, cx| e.scroll_to_line(line, cx)); window.focus(&e.read(cx).focus); } }))
                    .child(div().w(px(52.)).flex_none().text_size(px(10.5)).font_family(MONO_FONT).text_color(col).child(s.kind))
                    .child(div().flex_1().min_w_0().truncate().font_family(MONO_FONT).text_size(px(12.5)).child(s.name.clone()))
                    .child(div().text_size(px(11.)).text_color(t.faint).child((s.line + 1).to_string()))
            }).collect::<Vec<_>>()
        })).track_scroll(self.outline_scroll.clone()).flex_1().pb(px(10.)).into_any_element()
    }

    fn breadcrumbs(&mut self, idx: Option<usize>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.theme().clone();
        let idx = idx.or(self.active)?;
        let ed = self.tabs.get(idx)?.editor.clone();
        let is_active = self.active == Some(idx);
        if is_active { self.ensure_symbols(cx); }
        let (path, line) = ed.read_with(cx, |e, _| (e.path.clone().unwrap_or_default(), e.cursor_line_col().0 - 1));
        let rel = self.rel(&path);
        let mut parts: Vec<(String, bool)> = rel.split('/').map(|s| (s.to_string(), false)).collect();
        if is_active { for s in outline::path_at(&self.symbols, line) { parts.push((s.name.clone(), true)); } }
        let last = parts.len().saturating_sub(1);
        Some(div().h(px(26.)).flex_none().px(px(16.)).flex().items_center().gap(px(6.)).text_size(px(12.)).text_color(t.faint).overflow_hidden()
            .children(parts.into_iter().enumerate().flat_map(|(i, (p, sym))| {
                let mut v: Vec<AnyElement> = vec![];
                if i > 0 { v.push(icon("chevron", 9., t.faint).into_any_element()); }
                v.push(div().whitespace_nowrap().text_color(if i == last { t.text } else if sym { t.accent } else { t.dim }).font_family(if sym { MONO_FONT } else { crate::theme::UI_FONT }).child(p).into_any_element());
                v
            })).into_any_element())
    }

    fn git_op(&mut self, ok_msg: &'static str, f: impl FnOnce(String) -> Result<String, String> + Send + 'static, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let r = root.to_string_lossy().to_string();
        cx.spawn(async move |this, cx| {
            let res = cx.background_executor().spawn(async move { f(r) }).await;
            let _ = this.update(cx, |w, cx| {
                match res {
                    Ok(_) => { if !ok_msg.is_empty() { w.toast(ok_msg, false, cx); } }
                    Err(e) => w.toast(format!("Git：{}", e.lines().next().unwrap_or("失败")), true, cx),
                }
                w.refresh(cx);
                w.reload_heads(cx);
            });
        }).detach();
    }

    /// 提交 / 暂存之后，已打开文件相对 HEAD 的改动条要重新取基线
    fn reload_heads(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        for t in &self.tabs {
            let (rel, ed, r) = (self.rel(&t.path), t.editor.clone(), root.to_string_lossy().to_string());
            cx.spawn(async move |_, cx| {
                let head = cx.background_executor().spawn(async move { git::head_content(&r, &rel) }).await;
                let _ = ed.update(cx, |e, cx| e.set_head(head, cx));
            }).detach();
        }
    }

    fn do_commit(&mut self, cx: &mut Context<Self>) {
        let msg = self.commit_input.read(cx).text();
        if !self.changes.iter().any(|c| c.staged) { self.toast("没有已暂存的改动：先点文件前的圆圈暂存", true, cx); return; }
        if msg.trim().is_empty() { self.toast("请先写提交信息", true, cx); return; }
        self.commit_input.update(cx, |e, cx| e.clear(cx));
        self.git_op("已提交", move |r| git::commit(&r, &msg), cx);
    }

    fn git_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let staged: Vec<Change> = self.changes.iter().filter(|c| c.staged).cloned().collect();
        let unstaged: Vec<Change> = self.changes.iter().filter(|c| !c.staged).cloned().collect();
        let can_commit = !staged.is_empty() && !self.commit_input.read(cx).is_empty();
        let row = |i: usize, c: &Change, is_staged: bool, cx: &mut Context<Self>| {
            let t = cx.theme().clone();
            let (open_path, op_path) = (c.path.clone(), c.path.clone());
            let name = c.path.rsplit('/').next().unwrap_or(&c.path).to_string();
            let col = match c.status { 'D' => t.del, 'M' => t.modified, _ => t.add };
            div().id(("chg", i + if is_staged { 10_000 } else { 0 })).h(px(28.)).px(px(8.)).flex().items_center().gap(px(8.)).rounded(px(6.)).cursor_pointer().text_color(t.dim).hover(|s| s.bg(t.hover).text_color(t.text))
                .on_click(cx.listener(move |this, _, window, cx| { if let Some(r) = this.root.clone() { this.open_file(&r.join(&open_path).to_string_lossy(), None, window, cx); } }))
                .child(
                    div().id(("stg", i + if is_staged { 10_000 } else { 0 })).size(px(16.)).flex_none().rounded(px(5.)).flex().items_center().justify_center().border_1().cursor_pointer()
                        .border_color(if is_staged { t.accent } else { t.border_strong }).when(is_staged, |d| d.bg(t.accent))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let p = op_path.clone();
                            if is_staged { this.git_op("", move |r| git::unstage(&r, &p).map(|_| String::new()), cx) } else { this.git_op("", move |r| git::stage(&r, &p).map(|_| String::new()), cx) }
                        }))
                        .child(icon("check", 11., if is_staged { t.accent_ink } else { t.bg })),
                )
                .child(file_icon(&name, cx))
                .child(div().flex_1().min_w_0().truncate().child(c.path.clone()))
                .child(div().text_size(px(10.)).font_family(MONO_FONT).font_weight(FontWeight::BOLD).text_color(col).child(if c.status == '?' { "U".to_string() } else { c.status.to_string() }))
        };
        let group_title = |label: String, cx: &mut Context<Self>| { let t = cx.theme().clone(); div().px(px(8.)).pt(px(10.)).pb(px(4.)).text_size(px(11.5)).text_color(t.faint).font_weight(FontWeight::MEDIUM).child(label) };
        div().flex_1().min_h_0().flex().flex_col().px(px(6.)).overflow_hidden()
            .child(div().px(px(8.)).py(px(6.)).flex().items_center().gap(px(6.)).child(icon("branch", 14., t.dim)).child(div().font_weight(FontWeight::MEDIUM).child(self.branch.clone().unwrap_or_else(|| "非 Git 仓库".into()))).child(div().text_color(t.faint).child(format!("· {} 处改动", self.changes.len()))))
            .when(self.branch.is_some(), |d| d.child(
                div().mx(px(4.)).mb(px(4.)).p(px(8.)).flex().flex_col().gap(px(8.)).rounded(px(10.)).bg(t.elev).border_1().border_color(t.border)
                    .child(self.commit_input.clone())
                    .child(div().flex().gap(px(6.))
                        .child(btn("commit-btn", &format!("提交（{}）", staged.len()), true, cx).h(px(26.)).flex_1().when(!can_commit, |d| d.opacity(0.45)).on_click(cx.listener(|this, _, _, cx| this.do_commit(cx))))
                        .child(btn("stage-all", "全部暂存", false, cx).h(px(26.)).on_click(cx.listener(|this, _, _, cx| this.git_op("", |r| git::stage_all(&r).map(|_| String::new()), cx))))),
            ))
            .child(div().id("git-list").flex_1().min_h_0().overflow_y_scroll()
                .when(!staged.is_empty(), |d| d.child(group_title(format!("已暂存 · {}", staged.len()), cx)).children(staged.iter().enumerate().map(|(i, c)| row(i, c, true, cx))))
                .when(!unstaged.is_empty(), |d| d.child(group_title(format!("改动 · {}", unstaged.len()), cx)).children(unstaged.iter().enumerate().map(|(i, c)| row(i, c, false, cx))))
                .when(self.changes.is_empty(), |d| d.child(div().p(px(20.)).text_color(t.faint).flex().justify_center().child("工作区干净"))))
    }

    fn tabs_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let root = self.root.as_ref().map(|r| r.to_string_lossy().to_string()).unwrap_or_default();
        let paths: Vec<&str> = self.tabs.iter().map(|t| t.path.as_str()).collect();
        let hints = tabmenu::tab_hints(&root, &paths);
        let (mut pinned_els, mut scroll_els): (Vec<AnyElement>, Vec<AnyElement>) = (vec![], vec![]);
        for (i, tab) in self.tabs.iter().enumerate() {
            let on = self.active == Some(i);
            let dirty = tab.editor.read(cx).is_dirty();
            let reviewing = tab.editor.read(cx).in_review();
            let pinned = tab.pinned;
            let name = tab.path.rsplit('/').next().unwrap_or(&tab.path).to_string();
            let hint = hints[i].clone();
            let p = tab.path.clone();
            let el = div().id(("tab", i)).h(px(32.)).max_w(px(260.)).flex_none().pl(px(12.)).pr(px(6.)).flex().items_center().gap(px(8.)).rounded_tl(px(9.)).rounded_tr(px(9.)).cursor_pointer().relative()
                .text_color(if on { t.text } else { t.dim }).when(on, |d| d.bg(t.bg)).hover(|s| s.bg(if on { t.bg } else { t.hover }).text_color(t.text))
                .on_click(cx.listener(move |this, _, window, cx| this.open_file(&p, None, window, cx)))
                .on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, window, cx| { if !this.tabs.get(i).is_some_and(|t| t.pinned) { this.close_tab(i, window, cx); } }))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| { this.menu = None; this.tab_list = None; this.tab_menu = Some(TabMenu { pos: ev.position, ix: i }); cx.notify(); }))
                .on_drag(DragTab { ix: i, name: name.clone() }, |d, off, _, cx| cx.new(|_| Ghost { name: d.name.clone(), is_dir: false, offset: off }))
                .drag_over::<DragTab>(move |s, d, _, cx| {
                    // 悬停的标签：底色 + 朝向被拖标签的那一侧画边线，表示松手后被拖的标签会落在这里（Zed 同）
                    let t = cx.theme();
                    let s = s.bg(t.accent_soft);
                    if i < d.ix { s.border_l_2().border_color(t.accent) } else if i > d.ix { s.border_r_2().border_color(t.accent) } else { s }
                })
                .on_drop::<DragTab>(cx.listener(move |this, d: &DragTab, window, cx| this.move_tab(d.ix, i, window, cx)))
                .on_drop::<DragEntry>(cx.listener(|this, d: &DragEntry, window, cx| this.open_dragged_entry(d, window, cx)))
                .when(on, |d| d.child(div().absolute().top_0().left(px(10.)).right(px(10.)).h(px(2.)).rounded(px(2.)).bg(t.accent)))
                .child(file_icon(&name, cx))
                // 同名标签后面跟一小段所在目录，才分得清
                .child({
                    // 标签最宽 260：减去左右内边距 18、图标 14、关闭按钮 18、三处间距 24；有同名提示再减去提示的宽度和间距
                    let hint_w = hint.as_ref().map(|h| ui_text_width(window, h, 11.0) + 6.0).unwrap_or(0.0);
                    let name_w = 260.0 - 18.0 - 14.0 - 18.0 - 24.0 - hint_w - 2.0;
                    let shown = ellipsize(&name, name_w, |t| ui_text_width(window, t, 13.0));
                    div().min_w_0().flex().items_baseline().gap(px(6.)).child(div().truncate().child(shown)).when_some(hint, |d, h| d.child(div().flex_none().text_size(px(11.)).text_color(t.faint).child(h)))
                })
                .child(div().id(("tx", i)).size(px(18.)).flex_none().rounded(px(5.)).flex().items_center().justify_center().text_color(t.faint).hover(|s| s.bg(t.press).text_color(t.text))
                    .on_click(cx.listener(move |this, _, window, cx| { cx.stop_propagation(); if pinned { this.toggle_pin(i, cx); } else { this.close_tab(i, window, cx); } }))
                    .child(if pinned { icon("pin", 12., t.accent).into_any_element() } else if dirty || reviewing { div().size(px(7.)).rounded_full().bg(t.accent).into_any_element() } else { icon("x", 12., t.faint).into_any_element() }))
                .into_any_element();
            if pinned { pinned_els.push(el) } else { scroll_els.push(el) }
        }
        // 滚动区被推开时，在固定标签右侧画一条分隔线（Zed 同：可滚动且已滚动才画）
        let scrolled = self.tabs_scroll.max_offset().width > px(2.) && self.tabs_scroll.offset().x < px(0.);
        let has_pinned = !pinned_els.is_empty();
        div().id("tabs-bar").h(px(38.)).flex_none().flex().items_end().pl(px(6.)).pr(px(4.)).gap(px(2.)).bg(t.panel).border_b_1().border_color(t.border)
            .on_drop::<DragTab>(cx.listener(|this, d: &DragTab, window, cx| { let last = this.tabs.len().saturating_sub(1); this.move_tab(d.ix, last, window, cx) }))
            // 固定标签固定在左侧，不随滚动区移动
            .children(pinned_els)
            .when(has_pinned && scrolled, |d| d.child(div().flex_none().w(px(1.)).h(px(20.)).mb(px(6.)).bg(t.border_strong)))
            .child(div().id("tabs-scroll").flex_1().min_w_0().h_full().flex().items_end().gap(px(2.)).overflow_x_scroll().track_scroll(&self.tabs_scroll).children(scroll_els))
            // 「所有标签」下拉：标签多了、溢出了，从这里直接挑
            .when(self.tabs.len() >= 2, |d| d.child(
                div().id("tabs-all").flex_none().size(px(26.)).mb(px(3.)).rounded(px(7.)).flex().items_center().justify_center().cursor_pointer().text_color(t.dim).hover(|s| s.bg(t.hover).text_color(t.text))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.menu = None; this.tab_menu = None;
                        this.tab_list = if this.tab_list.is_some() { None } else { Some(ev.position) };
                        this.scroll_frames = 3; // 下拉展开后把当前标签那一行滚进可见范围
                        cx.notify();
                    }))
                    .child(icon("chevron_down", 14., t.dim))))
    }

    /// 「所有标签」下拉面板：按标签栏顺序列出全部标签，点哪个切到哪个
    fn tab_list_view(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pos = self.tab_list?;
        let t = cx.theme().clone();
        let root = self.root.as_ref().map(|r| r.to_string_lossy().to_string()).unwrap_or_default();
        let paths: Vec<&str> = self.tabs.iter().map(|t| t.path.as_str()).collect();
        let hints = tabmenu::tab_hints(&root, &paths);
        let vp = window.viewport_size();
        let w = 300.;
        let x = (pos.x - px(w) + px(16.)).max(px(8.)).min(vp.width - px(w + 8.));
        let y = pos.y + px(16.);
        let max_h = (vp.height - y - px(24.)).min(px(440.));
        let rows: Vec<AnyElement> = self.tabs.iter().enumerate().map(|(i, tab)| {
            let name = tab.path.rsplit('/').next().unwrap_or(&tab.path).to_string();
            let hint = hints[i].clone();
            let on = self.active == Some(i);
            let (pinned, dirty) = { let e = tab.editor.read(cx); (tab.pinned, e.is_dirty() || e.in_review()) };
            let p = tab.path.clone();
            div().id(("tl", i)).h(px(30.)).flex_none().px(px(10.)).flex().items_center().gap(px(8.)).rounded(px(7.)).cursor_pointer().text_color(t.text)
                .when(on, |d| d.bg(t.accent_soft)).hover(|s| s.bg(t.hover))
                .child(file_icon(&name, cx))
                .child({
                    // 下拉宽 300：减外边距 10、行内边距 20、图标 14、三处间距 24、右侧标记 12；有同名提示再减去提示宽度
                    let hint_w = hint.as_ref().map(|h| ui_text_width(window, h, 11.0) + 6.0).unwrap_or(0.0);
                    let shown = ellipsize(&name, 300.0 - 10.0 - 20.0 - 14.0 - 24.0 - 12.0 - hint_w - 2.0, |t| ui_text_width(window, t, 13.0));
                    div().flex_1().min_w_0().flex().items_baseline().gap(px(6.)).child(div().truncate().child(shown)).when_some(hint, |d, h| d.child(div().flex_none().text_size(px(11.)).text_color(t.faint).child(h)))
                })
                .when(pinned, |d| d.child(icon("pin", 12., t.accent)))
                .when(!pinned && dirty, |d| d.child(div().size(px(7.)).rounded_full().bg(t.accent)))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.tab_list = None;
                    this.open_file(&p, None, window, cx);
                    cx.notify();
                }))
                .into_any_element()
        }).collect();
        Some(
            div().absolute().inset_0().id("tablist-scrim").occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.tab_list = None; cx.notify(); }))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| { this.tab_list = None; cx.notify(); }))
                .child(
                    div().id("tablist").absolute().left(x).top(y).w(px(w)).max_h(max_h).p(px(5.)).flex().flex_col().overflow_y_scroll().track_scroll(&self.tab_list_scroll).rounded(px(11.)).bg(t.elev).border_1().border_color(t.border_strong)
                        .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.45), offset: point(px(0.), px(10.)), blur_radius: px(28.), spread_radius: px(0.) }])
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let (n, cur) = self.active_editor().map(|e| e.update(cx, |e, _| { let n = e.matches().len(); (n, e.search_current) })).unwrap_or((0, 0));
        let field = |e: &Entity<Editor>| div().w(px(190.)).child(e.clone());
        div().absolute().top(px(10.)).right(px(22.)).py(px(4.)).pl(px(12.)).pr(px(6.)).flex().flex_col().gap(px(2.)).rounded(px(10.)).bg(t.elev).border_1().border_color(t.border_strong)
            .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.4), offset: point(px(0.), px(8.)), blur_radius: px(24.), spread_radius: px(0.) }])
            .child(div().h(px(28.)).flex().items_center().gap(px(8.))
                .child(field(&self.find_input))
                .child(div().text_size(px(12.)).text_color(t.faint).min_w(px(44.)).child(if n == 0 { "无结果".to_string() } else { format!("{}/{}", cur + 1, n) }))
                .child(icon_button("find-toggle", "chevron_down", self.find_replace, cx).size(px(24.)).on_click(cx.listener(|this, _, _, cx| { this.find_replace = !this.find_replace; cx.notify(); })))
                .child(icon_button("find-x", "x", false, cx).size(px(24.)).on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx)))))
            .when(self.find_replace, |d| d.child(div().h(px(28.)).flex().items_center().gap(px(8.))
                .child(field(&self.replace_input))
                .child(btn("rep-one", "替换", false, cx).h(px(24.)).px(px(8.)).on_click(cx.listener(|this, _, _, cx| this.do_replace(false, cx))))
                .child(btn("rep-all", "全部", false, cx).h(px(24.)).px(px(8.)).on_click(cx.listener(|this, _, _, cx| this.do_replace(true, cx))))))
    }

    fn review_bar(&self, ed: &Entity<Editor>, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let t = cx.theme().clone();
        let n = ed.update(cx, |e, _| if e.in_review() { Some(e.review_hunk_count()) } else { None })?;
        let (e1, e2) = (ed.clone(), ed.clone());
        Some(
            div().absolute().bottom(px(18.)).left_0().right_0().flex().justify_center().child(
                div().flex().items_center().gap(px(8.)).pl(px(14.)).pr(px(6.)).h(px(36.)).rounded(px(12.)).bg(t.elev).border_1().border_color(t.accent_line)
                    .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.45), offset: point(px(0.), px(10.)), blur_radius: px(28.), spread_radius: px(0.) }])
                    .child(div().text_color(t.dim).child("审阅 AI 改动 ·")).child(div().text_color(t.accent).font_weight(FontWeight::BOLD).child(format!("{n} 处")))
                    .child(btn("rv-reject", "全部拒绝", false, cx).h(px(26.)).on_click(move |_, _, cx| { e1.update(cx, |e, cx| e.reject_all(cx)); }))
                    .child(btn("rv-accept", "全部接受 ⌘↵", true, cx).h(px(26.)).on_click(move |_, _, cx| { e2.update(cx, |e, cx| e.accept_all(cx)); })),
            ),
        )
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let ed = self.active_editor();
        let (pos, lang) = ed.as_ref().map(|e| { let e = e.read(cx); (Some(e.cursor_line_col()), syntax::lang_label(e.lang)) }).unwrap_or((None, ""));
        let near = ed.as_ref().and_then(|e| e.read(cx).diagnostic_near_cursor().map(|d| (d.severity, d.message.lines().next().unwrap_or("").to_string())));
        let provider = match self.settings.provider.as_str() { "mock" => "演示模式".to_string(), "claude-code" => "Claude Code".to_string(), _ => self.settings.model.clone() };
        div().h(px(26.)).flex_none().flex().items_center().gap(px(14.)).px(px(12.)).bg(t.panel).border_t_1().border_color(t.border).text_size(px(12.)).text_color(t.dim)
            .when_some(self.branch.clone(), |d, b| d.child(div().flex().items_center().gap(px(5.)).child(icon("branch", 13., t.dim)).child(b)))
            .when(!self.changes.is_empty(), |d| d.child(div().id("st-chg").cursor_pointer().hover(|s| s.text_color(t.text)).on_click(cx.listener(|this, _, _, cx| { this.sidebar = true; this.side_view = SideView::Git; cx.notify(); })).child(format!("{} 处改动", self.changes.len()))))
            .when(self.diag_counts() != (0, 0), |d| { let (ne, nw) = self.diag_counts(); d.child(
                div().id("st-diag").flex().items_center().gap(px(10.)).cursor_pointer().hover(|s| s.text_color(t.text))
                    .on_click(cx.listener(|this, _, _, cx| { this.sidebar = true; this.side_view = SideView::Problems; cx.notify(); }))
                    .when(ne > 0, |d| d.child(div().flex().items_center().gap(px(5.)).child(div().size(px(7.)).rounded_full().bg(t.del)).child(format!("{ne}"))))
                    .when(nw > 0, |d| d.child(div().flex().items_center().gap(px(5.)).child(div().size(px(7.)).rounded_full().bg(t.modified)).child(format!("{nw}")))))
            })
            .child(div().flex_1().min_w_0().truncate().text_color(match near.as_ref().map(|n| n.0) { Some(1) => t.del, Some(2) => t.modified, _ => t.dim }).child(near.map(|n| n.1).unwrap_or_default()))
            .when_some(pos, |d, (l, c)| d.child(format!("行 {l}，列 {c}")).child(lang))
            .child(div().id("st-ai").flex().items_center().gap(px(6.)).cursor_pointer().hover(|s| s.text_color(t.text)).on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)))
                .child(div().size(px(6.)).rounded_full().bg(if self.settings.provider == "mock" { t.modified } else { t.add })).child(provider))
    }

    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        div().flex_1().flex().items_center().px(px(90.)).bg(t.bg).child(
            div().w(px(560.)).flex().flex_col().gap(px(10.))
                .child(div().flex().items_end().child(div().text_size(px(48.)).font_weight(FontWeight::BOLD).line_height(px(52.)).child("Quill")).child(div().text_size(px(48.)).font_weight(FontWeight::BOLD).line_height(px(52.)).text_color(t.accent).child(".")))
                .child(div().text_size(px(15.)).text_color(t.dim).mb(px(18.)).child("用对话改代码。每一处改动，你都看得见、收得回。"))
                .child(div().flex().gap(px(8.)).mb(px(18.))
                    .child(btn("w-open", "打开文件夹", true, cx).h(px(34.)).px(px(16.)).on_click(cx.listener(|this, _, window, cx| this.pick_folder(window, cx))))
                    .child(btn("w-set", "设置", false, cx).h(px(34.)).px(px(16.)).on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)))))
                .when(!self.recents.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(t.faint).child("最近打开")).children(self.recents.iter().take(6).enumerate().map(|(i, r)| {
                    let p = PathBuf::from(r);
                    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let home = std::env::var("HOME").unwrap_or_default();
                    div().id(("recent", i)).flex().gap(px(12.)).px(px(10.)).py(px(6.)).rounded(px(8.)).cursor_pointer().hover(|s| s.bg(t.hover))
                        .on_click(cx.listener(move |this, _, window, cx| this.open_root(p.clone(), window, cx)))
                        .child(div().child(name)).child(div().text_color(t.faint).truncate().child(r.replacen(&home, "~", 1)))
                })))
                .child(div().mt(px(20.)).flex().flex_col().gap(px(8.)).text_color(t.dim).children([("⌘P", "跳转到文件"), ("⇧⌘P", "命令面板"), ("⌘L", "呼出对话"), ("⌘K", "就地改写选中代码"), ("⌘J", "终端")].into_iter().map(|(k, d)| {
                    div().flex().items_center().gap(px(12.)).child(div().w(px(56.)).flex().child(kbd(k, cx))).child(d)
                }))),
        )
    }

    fn context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.menu.as_ref()?;
        let t = cx.theme().clone();
        let (path, is_dir) = (m.path.clone(), m.is_dir);
        let dir = if is_dir { path.clone() } else { Path::new(&path).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default() };
        let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let items: Vec<(&str, usize)> = vec![("新建文件", 0), ("新建文件夹", 1), ("重命名", 2), ("删除", 3), ("在访达中显示", 4)];
        Some(
            div().absolute().inset_0().id("ctx-scrim").occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| { this.menu = None; cx.notify(); }))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| { this.menu = None; cx.notify(); }))
                .child(
                    div().absolute().left(m.pos.x).top(m.pos.y).w(px(180.)).p(px(5.)).rounded(px(11.)).bg(t.elev).border_1().border_color(t.border_strong)
                        .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.45), offset: point(px(0.), px(10.)), blur_radius: px(28.), spread_radius: px(0.) }])
                        .children(items.into_iter().map(|(label, k)| {
                            let (path, dir, name) = (path.clone(), dir.clone(), name.clone());
                            div().id(("ctx", k)).h(px(28.)).px(px(10.)).flex().items_center().rounded(px(7.)).cursor_pointer().text_color(if k == 3 { t.del } else { t.text }).hover(|s| s.bg(t.hover)).child(label)
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.menu = None;
                                    match k {
                                        0 => this.prompt("新建文件", "", PromptKind::NewFile(dir.clone()), window, cx),
                                        1 => this.prompt("新建文件夹", "", PromptKind::NewFolder(dir.clone()), window, cx),
                                        2 => this.prompt("重命名", &name, PromptKind::Rename(path.clone()), window, cx),
                                        3 => this.prompt(&format!("删除「{name}」？此操作不可撤销"), "", PromptKind::ConfirmDelete(path.clone()), window, cx),
                                        _ => { let _ = std::process::Command::new("open").arg("-R").arg(&path).spawn(); }
                                    }
                                    cx.notify();
                                }))
                        })),
                )
                .into_any_element(),
        )
    }

    fn handle_h(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        div().id("h-term").h(px(1.)).flex_none().relative().bg(t.border).cursor_row_resize()
            .child(div().absolute().left_0().right_0().top(px(-3.)).h(px(7.)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| { this.resizing = Some((Resize::Term, f32::from(ev.position.y), this.term_h)); cx.notify(); }))
    }

    fn handle(&self, id: &'static str, which: Resize, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let active = self.resizing.map(|r| r.0 == which).unwrap_or(false);
        div().id(id).w(px(1.)).flex_none().relative().bg(t.border).cursor_col_resize()
            .child(div().absolute().top_0().bottom_0().left(px(-3.)).w(px(7.)).when(active, |d| d.child(div().absolute().top_0().bottom_0().left(px(3.)).w(px(2.)).bg(t.accent)))
                .hover(|s| s.bg(t.accent_soft)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let (pos, w) = match which { Resize::Side => (f32::from(ev.position.x), this.side_w), Resize::Agent => (f32::from(ev.position.x), this.agent_w), Resize::Term => (f32::from(ev.position.y), this.term_h) };
                this.resizing = Some((which, pos, w));
                cx.notify();
            }))
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        // 面板开合动画：每帧向目标靠近
        let (st, at) = (if self.sidebar && self.root.is_some() { 1.0 } else { 0.0 }, if self.agent_open { 1.0 } else { 0.0 });
        let mut animating = false;
        let tt = if self.term_open { 1.0 } else { 0.0 };
        for (cur, target) in [(&mut self.side_t, st), (&mut self.agent_t, at), (&mut self.term_t, tt)] {
            let d = target - *cur;
            if d.abs() > 0.003 { *cur += d * 0.28; animating = true; } else { *cur = target; }
        }
        if animating { window.request_animation_frame(); }
        let warm = if self.warm_frames > 0 { self.warm_frames -= 1; window.request_animation_frame(); Some(Self::warm_element(&t)) } else { None };

        self.persist_session();
        if self.scroll_frames > 0 {
            self.scroll_frames -= 1;
            window.request_animation_frame();
            if let Some(ix) = self.active.and_then(|a| tabmenu::scroll_index(a, self.pinned_count())) { self.tabs_scroll.scroll_to_item(ix); }
            if self.tab_list.is_some() { if let Some(a) = self.active { self.tab_list_scroll.scroll_to_item(a); } }
        }
        let editor = self.active_editor();
        let review = editor.as_ref().and_then(|e| self.review_bar(e, cx));
        let center = if self.root.is_none() {
            self.welcome(cx).into_any_element()
        } else {
            div().flex_1().min_w_0().flex().flex_col().bg(t.bg)
                .child(self.tabs_bar(window, cx))
                .children(if self.split { None } else { self.breadcrumbs(None, cx) })
                .child({ let zone = match &editor {
                    Some(e) if self.split && self.left_tab < self.tabs.len() && self.right_tab < self.tabs.len() => {
                        let popups: Vec<AnyElement> = [
                            review.map(|r| r.into_any_element()),
                            self.find_open.then(|| self.find_bar(cx).into_any_element()),
                            self.inline.clone().map(|i| i.into_any_element()),
                            self.completion_view(cx),
                            self.hover_view(cx),
                        ].into_iter().flatten().collect();
                        let (li, ri) = (self.left_tab, self.right_tab);
                        let crumbs = [self.breadcrumbs(Some(li), cx), self.breadcrumbs(Some(ri), cx)];
                        let eds = [self.tabs[li].editor.clone(), self.tabs[ri].editor.clone()];
                        let _ = e;
                        let mut popups = Some(popups);
                        let down = self.split_down;
                        div().flex_1().min_h_0().flex().when(down, |d| d.flex_col()).children(crumbs.into_iter().zip(eds).enumerate().map(|(k, (crumb, ed))| {
                            let focused = (k == 1) == self.focus_right;
                            // 两个窗格各占一半；中间的分隔线：并排是竖线，叠放是横线
                            div().flex_1().min_w_0().min_h_0().flex().flex_col().when(k == 1, |d| if down { d.border_t_1().border_color(t.border) } else { d.border_l_1().border_color(t.border) })
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.focus_pane(k == 1, cx)))
                                .children(crumb)
                                .child(div().flex_1().min_h_0().relative().child(ed).when(focused, |d| d.children(popups.take().unwrap_or_default())))
                        })).into_any_element()
                    }
                    Some(e) => div().flex_1().min_h_0().relative().child(e.clone()).when(self.find_open, |d| d.child(self.find_bar(cx))).children(review).when_some(self.inline.clone(), |d, i| d.child(i)).children(self.completion_view(cx)).children(self.hover_view(cx)).into_any_element(),
                    None => div().flex_1().flex().items_center().justify_center().flex_col().gap(px(6.)).child(div().text_size(px(26.)).font_weight(FontWeight::BOLD).child("选一个文件开始")).child(div().text_color(t.dim).child("⌘P 跳转文件 · ⌘L 和 AI 对话")).into_any_element(),
                }; self.editor_zone(zone, cx) })
                .when(self.term_t > 0.01, |d| d
                    .child(self.handle_h(cx))
                    .child(div().flex_none().h(px(self.term_h * self.term_t)).overflow_hidden().bg(t.bg).flex().flex_col()
                        .child(div().h(px(30.)).flex_none().px(px(14.)).flex().items_center().gap(px(8.)).text_color(t.dim).text_size(px(12.)).font_weight(FontWeight::MEDIUM).child(icon("terminal", 14., t.dim)).child("终端").child(div().flex_1())
                            .child(icon_button("term-x", "x", false, cx).size(px(22.)).on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx)))))
                        .child(div().flex_1().min_h_0().children(self.terminal.clone()))))
                .into_any_element()
        };
        let center = self.center_drop(center, cx);

        let overlay = match &self.overlay {
            Overlay::Palette(p) => Some(p.clone().into_any_element()),
            Overlay::Settings(s) => Some(s.clone().into_any_element()),
            Overlay::Prompt(p) => Some(p.clone().into_any_element()),
            Overlay::None => None,
        };

        div().id("workspace").size_full().flex().flex_col().relative().bg(t.bg).text_color(t.text).font_family(UI_FONT).text_size(px(13.)).key_context("Workspace").track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Save, _, cx| this.save_active(cx)))
            .on_action(cx.listener(|this, _: &UndoFileMove, window, cx| this.undo_file_move(window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| { if let Some(a) = this.active { this.close_tab(a, window, cx); } }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| { if this.tabs.len() > 1 { let n = (this.active.unwrap_or(0) + 1) % this.tabs.len(); let p = this.tabs[n].path.clone(); this.open_file(&p, None, window, cx); } }))
            .on_action(cx.listener(|this, _: &PrevTab, window, cx| { if this.tabs.len() > 1 { let n = (this.active.unwrap_or(0) + this.tabs.len() - 1) % this.tabs.len(); let p = this.tabs[n].path.clone(); this.open_file(&p, None, window, cx); } }))
            .on_action(cx.listener(|this, _: &QuickOpen, window, cx| this.open_palette(PaletteMode::Files, window, cx)))
            .on_action(cx.listener(|this, _: &CommandPalette, window, cx| this.open_palette(PaletteMode::Commands, window, cx)))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.request_quit(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| { this.sidebar = !this.sidebar; this.save_layout(); cx.notify(); }))
            .on_action(cx.listener(|this, _: &SplitRight, _, cx| this.toggle_split(cx)))
            .on_action(cx.listener(|this, _: &SplitDown, _, cx| this.toggle_split_dir(true, cx)))
            .on_action(cx.listener(|this, _: &GotoDefinition, window, cx| this.goto_definition(window, cx)))
            .on_action(cx.listener(|this, _: &ShowHover, _, cx| this.show_hover(cx)))
            .on_action(cx.listener(|this, _: &TriggerCompletion, _, cx| this.request_completion(true, cx)))
            .on_action(cx.listener(|this, _: &ShowProblems, _, cx| { this.sidebar = true; this.side_view = SideView::Problems; cx.notify(); }))
            .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.completion_step(-1, cx)))
            .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.completion_step(1, cx)))
            .on_action(cx.listener(|this, _: &Enter, _, cx| this.accept_selected_completion(cx)))
            .on_action(cx.listener(|this, _: &crate::actions::Tab, _, cx| this.accept_selected_completion(cx)))
            .on_action(cx.listener(|this, _: &GotoSymbol, window, cx| this.open_palette(PaletteMode::Symbols, window, cx)))
            .on_action(cx.listener(|this, _: &GotoLine, window, cx| this.open_palette(PaletteMode::Line, window, cx)))
            .on_action(cx.listener(|this, _: &ShowOutline, _, cx| { this.sidebar = true; this.side_view = SideView::Outline; cx.notify(); }))
            .on_action(cx.listener(|this, _: &ToggleTerminal, window, cx| this.toggle_terminal(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleAgent, _, cx| { this.agent_open = !this.agent_open; this.save_layout(); cx.notify(); }))
            .on_action(cx.listener(|this, _: &FocusAgent, window, cx| this.focus_agent(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleModelMenu, window, cx| { this.focus_agent(window, cx); this.agent.update(cx, |a, cx| a.toggle_model_menu(cx)); }))
            .on_action(cx.listener(|this, _: &ProjectSearch, window, cx| { this.sidebar = true; this.side_view = SideView::Search; window.focus(&this.search_input.read(cx).focus); cx.notify(); }))
            .on_action(cx.listener(|this, _: &ShowFiles, _, cx| { this.sidebar = true; this.side_view = SideView::Files; cx.notify(); }))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| this.pick_folder(window, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleTheme, window, cx| this.toggle_theme(window, cx)))
            .on_action(cx.listener(|this, _: &NewThread, _, cx| this.agent.update(cx, |a, cx| a.new_thread(cx))))
            .on_action(cx.listener(|this, _: &FindReplace, window, cx| this.open_replace(window, cx)))
            .on_action(cx.listener(|this, _: &FindInFile, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &ApplyLatest, _, cx| this.agent.update(cx, |a, cx| a.apply_latest(cx))))
            .on_action(cx.listener(|this, _: &AcceptReview, _, cx| { if let Some(e) = this.active_editor() { e.update(cx, |e, cx| e.accept_all(cx)); } }))
            .on_action(cx.listener(|this, _: &RejectReview, _, cx| { if let Some(e) = this.active_editor() { e.update(cx, |e, cx| e.reject_all(cx)); } }))
            .on_action(cx.listener(|this, _: &InlineAssist, window, cx| this.open_inline(window, cx)))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if let Some((which, x0, w0)) = this.resizing {
                    let dx = f32::from(ev.position.x) - x0;
                    let dy = f32::from(ev.position.y) - x0;
                    let total = f32::from(window.viewport_size().width);
                    match which {
                        Resize::Term => this.term_h = (w0 - dy).clamp(120.0, 620.0),
                        Resize::Side => this.side_w = (w0 + dx).clamp(180.0, 520.0),
                        Resize::Agent => this.agent_w = (w0 - dx).clamp(320.0, (total * 0.6).max(360.0)),
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| { if this.resizing.take().is_some() { this.save_layout(); cx.notify(); } }))
            .children(warm)
            .child(self.titlebar(cx))
            .child(
                div().flex_1().min_h_0().flex()
                    .child(div().flex_none().w(px(self.side_w * self.side_t)).overflow_hidden().bg(t.panel).opacity(self.side_t.min(1.0))
                        .child(div().w(px(self.side_w)).h_full().child(self.sidebar_view(cx))))
                    .when(self.side_t > 0.99, |d| d.child(self.handle("h-side", Resize::Side, cx)))
                    .child(center)
                    .when(self.agent_t > 0.99, |d| d.child(self.handle("h-agent", Resize::Agent, cx)))
                    .child(div().flex_none().w(px(self.agent_w * self.agent_t)).overflow_hidden().bg(t.panel).opacity(self.agent_t.min(1.0))
                        .child(div().w(px(self.agent_w)).h_full().child(self.agent_view()))),
            )
            .child(self.status_bar(cx))
            .children(self.context_menu(cx))
            .children(self.tab_menu_view(window, cx))
            .children(self.tab_list_view(window, cx))
            .children(overlay)
            .child(div().absolute().bottom(px(40.)).left_0().right_0().flex().flex_col().items_center().gap(px(8.)).children(self.toasts.iter().map(|ts| {
                div().px(px(16.)).py(px(9.)).rounded(px(11.)).bg(t.elev).border_1().border_color(if ts.error { t.del } else { t.border_strong }).text_color(if ts.error { t.del } else { t.text })
                    .shadow(vec![BoxShadow { color: hsla(0., 0., 0., 0.4), offset: point(px(0.), px(8.)), blur_radius: px(24.), spread_radius: px(0.) }]).child(ts.text.clone())
            })))
    }
}

#[cfg(test)]
mod tests {
    use super::startup_root; // 不用 super::*：会引入 gpui 的 test 宏
    use std::path::PathBuf;

    // 为什么单独测：启动自动打开上次项目是为了尽早预热 Claude Code；
    // 选错了（目录已删仍去打开、或压过显式指定的项目）界面上就是打开一个不存在的项目 / 开发脚本跑错目录。

    #[test]
    fn 显式指定优先() {
        let r = vec!["/a".to_string()];
        assert_eq!(startup_root(Some("/x".into()), &r, |_| true), Some(PathBuf::from("/x")));
    }

    #[test]
    fn 取最近第一个存在的目录() {
        let r = vec!["/gone".to_string(), "/b".to_string(), "/c".to_string()];
        assert_eq!(startup_root(None, &r, |p| p != "/gone"), Some(PathBuf::from("/b")));
    }

    #[test]
    fn 都不存在或为空则停在欢迎页() {
        assert_eq!(startup_root(None, &[], |_| true), None);
        assert_eq!(startup_root(None, &["/gone".to_string()], |_| false), None);
        assert_eq!(startup_root(Some(String::new()), &[], |_| true), None);
    }
}
