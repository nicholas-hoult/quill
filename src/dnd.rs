//! 拖放的纯逻辑（#15）：文件树移动、标签页重排、分屏落点、外部文件（Finder 拖入）。
//! 为什么单独测：这些判定错了，界面上的表现是——文件被移进自己里面（数据错乱）、移到同名文件上覆盖、
//! 高亮了不会生效的目录（用户以为能放）、拖完标签顺序和激活标签对不上、拖入的文件夹被当成文件。
//! 路径一律是绝对路径字符串（和 `Workspace` 里的一致，分隔符 `/`），不碰文件系统的函数都带 `exists` 闭包，便于测试。
//! 对标 Zed（commit 72ff4e05）：`project_panel::{drag_onto, move_worktree_entry, highlight_entry_for_selection_drag}`、
//! `workspace::pane::{handle_drag_move, handle_tab_drop}`、`project_panel::drop_external_files`。
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum MoveError {
    /// 把文件夹移进它自己或它的子孙
    IntoSelf,
    /// 目标目录里已有同名项（文件名）
    Exists(String),
    /// 源路径没有文件名（根目录之类）
    NoName,
}

impl MoveError {
    pub fn message(&self) -> String {
        match self {
            MoveError::IntoSelf => "不能把文件夹移到它自己里面".into(),
            MoveError::Exists(n) => format!("目标位置已有同名项「{n}」"),
            MoveError::NoName => "无法移动这个项目".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub from: String,
    pub to: String,
}

fn parent_of(p: &str) -> Option<&str> {
    p.rsplit_once('/').map(|(a, _)| if a.is_empty() { "/" } else { a })
}

fn name_of(p: &str) -> Option<&str> {
    p.rsplit('/').next().filter(|n| !n.is_empty())
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// 落点对应的目录：目标是文件夹就是它自己，是文件就是它所在的目录（Zed：`destination_is_file`）。
pub fn dest_dir(target: &str, target_is_dir: bool) -> String {
    if target_is_dir { target.to_string() } else { parent_of(target).unwrap_or("/").to_string() }
}

/// `p` 是 `dir` 本身或在它里面（按路径分段比较，`/p/docs2` 不算在 `/p/docs` 里）。
pub fn is_under(p: &str, dir: &str) -> bool {
    p == dir || p.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/') || dir.ends_with('/'))
}

/// 规划一次移动：`Ok(None)` 表示原地不动（不算错误，也不提示）。
pub fn plan_move(src: &str, target: &str, target_is_dir: bool, exists: impl Fn(&str) -> bool) -> Result<Option<Move>, MoveError> {
    let name = name_of(src).ok_or(MoveError::NoName)?;
    let dir = dest_dir(target, target_is_dir);
    if is_under(&dir, src) { return Err(MoveError::IntoSelf); }
    let to = join(&dir, name);
    if to == src { return Ok(None); }
    if exists(&to) { return Err(MoveError::Exists(name.to_string())); }
    Ok(Some(Move { from: src.to_string(), to }))
}

/// 拖动途中要高亮哪个目录：就是松手后会放进的目录；放了也不会有变化 / 不允许的位置返回 `None`
/// （Zed：单个条目不高亮它自己所在的目录和同级文件）。
pub fn drop_highlight(src: &str, target: &str, target_is_dir: bool) -> Option<String> {
    let dir = dest_dir(target, target_is_dir);
    if is_under(&dir, src) { return None; }
    if parent_of(src) == Some(dir.as_str()) { return None; }
    Some(dir)
}

/// 移动 `from` → `to` 之后，原先在 `from` 之内的路径 `p` 现在的路径；不在其内返回 `None`。
pub fn rewrite_path(p: &str, from: &str, to: &str) -> Option<String> {
    if !is_under(p, from) { return None; }
    Some(format!("{to}{}", &p[from.len()..]))
}

/// 展开状态里被移动目录下的路径一并改写。
pub fn rewrite_set(set: &HashSet<String>, from: &str, to: &str) -> HashSet<String> {
    set.iter().map(|p| rewrite_path(p, from, to).unwrap_or_else(|| p.clone())).collect()
}

/// 文件移动的撤销栈（对标 Zed `UndoManager` 里的 Rename，只做撤销，不做重做）。
#[derive(Default)]
pub struct MoveHistory {
    stack: Vec<Move>,
}

impl MoveHistory {
    pub fn record(&mut self, m: Move) { self.stack.push(m); }
    /// 最近一次移动的反向操作（不出栈：撤销成功后才调 `pop`）。
    pub fn last_inverse(&self) -> Option<Move> { self.stack.last().map(|m| Move { from: m.to.clone(), to: m.from.clone() }) }
    pub fn pop(&mut self) { self.stack.pop(); }
    pub fn is_empty(&self) -> bool { self.stack.is_empty() }
}

/// 把下标 `from` 的元素移到 `to`（先取出再插入，最终落在 `to`）。
pub fn reorder<T>(v: &mut Vec<T>, from: usize, to: usize) {
    if from >= v.len() || to >= v.len() || from == to { return; }
    let item = v.remove(from);
    v.insert(to, item);
}

/// `reorder(from, to)` 之后，原来下标 `i` 的元素的新下标（用来修正 active / 分屏的下标）。
pub fn remap_index(i: usize, from: usize, to: usize) -> usize {
    if i == from { to }
    else if from < to && i > from && i <= to { i - 1 }
    else if from > to && i >= to && i < from { i + 1 }
    else { i }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side { Left, Right, Top, Bottom }

impl Side {
    /// 上 / 下边缘：两个窗格上下叠放（Zed 的 `SplitDirection::Up / Down`）；左 / 右是左右并排
    pub fn is_vertical(self) -> bool { matches!(self, Side::Top | Side::Bottom) }
    /// 被拖的标签放在第一个窗格（左 / 上）还是第二个（右 / 下）
    pub fn dragged_first(self) -> bool { matches!(self, Side::Left | Side::Top) }
}

/// 文件树里被拖动的条目（GPUI 拖动值）
#[derive(Clone, Debug)]
pub struct DragEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
}

/// 被拖动的标签页（GPUI 拖动值）
#[derive(Clone, Debug)]
pub struct DragTab {
    pub ix: usize,
    pub name: String,
}

/// 拖动时的落点提示：画在界面上告诉用户「松手会发生什么」。
#[derive(Clone, Debug, PartialEq)]
pub enum DropHint {
    /// 文件树：松手后会放进这个目录
    TreeDir(String),
    /// 编辑区：拖入的文件松手后会打开
    OpenFiles,
    /// 编辑区：标签拖到左 / 右边缘，松手后分屏
    Split(Side),
}

/// 标签拖到编辑区时的分屏落点（Zed `handle_drag_move`）：光标离边缘不到「短边 × frac」就算落在该边，
/// 取最近的那条边；上 / 下边缘 = 上下拆分，左 / 右边缘 = 左右拆分。
pub fn split_zone(x: f32, y: f32, w: f32, h: f32, frac: f32) -> Option<Side> {
    let size = w.min(h) * frac;
    let (l, r, t, b) = (x, w - x, y, h - y);
    let near = l < size || r < size || t < size || b < size;
    if !near { return None; }
    // 取最近的边；并列时按 Zed 的顺序（上、右、下、左）先到先得
    let edges = [(t, Some(Side::Top)), (r, Some(Side::Right)), (b, Some(Side::Bottom)), (l, Some(Side::Left))];
    let mut best = edges[0];
    for e in &edges[1..] { if e.0 < best.0 { best = *e; } }
    best.1
}

/// 递归复制 `src` 到目录 `dest_dir` 下（保留文件名）；目标已存在返回 `AlreadyExists`。返回新路径。
pub fn copy_into(src: &Path, dest_dir: &Path) -> std::io::Result<PathBuf> {
    fn rec(from: &Path, to: &Path) -> std::io::Result<()> {
        if from.is_dir() {
            std::fs::create_dir(to)?;
            for e in std::fs::read_dir(from)? {
                let e = e?;
                rec(&e.path(), &to.join(e.file_name()))?;
            }
        } else {
            std::fs::copy(from, to)?;
        }
        Ok(())
    }
    let name = src.file_name().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "没有文件名"))?;
    let to = dest_dir.join(name);
    if to.exists() { return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "已存在")); }
    if src.is_dir() && is_under(&to.to_string_lossy(), &src.to_string_lossy()) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "不能复制到自己里面"));
    }
    rec(src, &to)?;
    Ok(to)
}

/// Finder 拖入的路径分类：文件、文件夹，不存在的丢掉（拖拽板里偶尔有过期路径）。
#[derive(Debug, PartialEq, Default)]
pub struct ExternalPlan {
    pub files: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
}

pub fn external_plan(paths: &[PathBuf]) -> ExternalPlan {
    let mut plan = ExternalPlan::default();
    for p in paths {
        if p.is_dir() { plan.dirs.push(p.clone()); } else if p.is_file() { plan.files.push(p.clone()); }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> bool { false }

    #[test]
    fn 文件移进文件夹() {
        assert_eq!(plan_move("/p/a.txt", "/p/docs", true, none), Ok(Some(Move { from: "/p/a.txt".into(), to: "/p/docs/a.txt".into() })));
    }

    #[test]
    fn 落在文件上就放进它所在的目录() {
        assert_eq!(plan_move("/p/a.txt", "/p/docs/b.md", false, none), Ok(Some(Move { from: "/p/a.txt".into(), to: "/p/docs/a.txt".into() })));
    }

    #[test]
    fn 移到项目根目录() {
        assert_eq!(plan_move("/p/docs/a.txt", "/p", true, none), Ok(Some(Move { from: "/p/docs/a.txt".into(), to: "/p/a.txt".into() })));
    }

    #[test]
    fn 原地不动不算错也不动() {
        assert_eq!(plan_move("/p/docs/a.txt", "/p/docs", true, none), Ok(None));
        assert_eq!(plan_move("/p/docs/a.txt", "/p/docs/b.md", false, none), Ok(None));
    }

    #[test]
    fn 文件夹不能移进自己或子孙() {
        assert_eq!(plan_move("/p/docs", "/p/docs", true, none), Err(MoveError::IntoSelf));
        assert_eq!(plan_move("/p/docs", "/p/docs/sub", true, none), Err(MoveError::IntoSelf));
        // 落在自己里面的文件上，目录也是自己
        assert_eq!(plan_move("/p/docs", "/p/docs/x.md", false, none), Err(MoveError::IntoSelf));
    }

    #[test]
    fn 前缀相同的兄弟目录不是子孙() {
        assert_eq!(plan_move("/p/docs", "/p/docs2", true, none), Ok(Some(Move { from: "/p/docs".into(), to: "/p/docs2/docs".into() })));
        assert!(!is_under("/p/docs2/x", "/p/docs"));
        assert!(is_under("/p/docs/x", "/p/docs"));
        assert!(is_under("/p/docs", "/p/docs"));
    }

    #[test]
    fn 目标有同名项就报错而不是覆盖() {
        let r = plan_move("/p/a.txt", "/p/docs", true, |p| p == "/p/docs/a.txt");
        assert_eq!(r, Err(MoveError::Exists("a.txt".into())));
        assert!(r.unwrap_err().message().contains("a.txt"));
    }

    #[test]
    fn 高亮目录_文件夹本身和文件的父目录() {
        assert_eq!(drop_highlight("/p/a.txt", "/p/docs", true), Some("/p/docs".into()));
        assert_eq!(drop_highlight("/p/a.txt", "/p/docs/b.md", false), Some("/p/docs".into()));
    }

    #[test]
    fn 高亮目录_放了没变化或不允许的位置不高亮() {
        // 自己所在的目录、同级文件：放了也没变化
        assert_eq!(drop_highlight("/p/docs/a.txt", "/p/docs", true), None);
        assert_eq!(drop_highlight("/p/docs/a.txt", "/p/docs/b.md", false), None);
        // 文件夹拖到自己、子孙上：不允许
        assert_eq!(drop_highlight("/p/docs", "/p/docs", true), None);
        assert_eq!(drop_highlight("/p/docs", "/p/docs/sub", true), None);
    }

    #[test]
    fn 路径改写_本身和子孙都跟着变_兄弟不变() {
        assert_eq!(rewrite_path("/p/docs", "/p/docs", "/p/x/docs"), Some("/p/x/docs".into()));
        assert_eq!(rewrite_path("/p/docs/a/b.md", "/p/docs", "/p/x/docs"), Some("/p/x/docs/a/b.md".into()));
        assert_eq!(rewrite_path("/p/docs2/a.md", "/p/docs", "/p/x/docs"), None);
        let set: HashSet<String> = ["/p/docs", "/p/docs/a", "/p/src"].iter().map(|s| s.to_string()).collect();
        let got = rewrite_set(&set, "/p/docs", "/p/x/docs");
        assert!(got.contains("/p/x/docs") && got.contains("/p/x/docs/a") && got.contains("/p/src") && got.len() == 3);
    }

    #[test]
    fn 撤销栈_后进先出_成功后才出栈() {
        let mut h = MoveHistory::default();
        assert!(h.is_empty() && h.last_inverse().is_none());
        h.record(Move { from: "/p/a".into(), to: "/p/d/a".into() });
        h.record(Move { from: "/p/b".into(), to: "/p/d/b".into() });
        assert_eq!(h.last_inverse(), Some(Move { from: "/p/d/b".into(), to: "/p/b".into() }));
        // 没 pop 之前，再问还是同一个（撤销失败时不丢记录）
        assert_eq!(h.last_inverse(), Some(Move { from: "/p/d/b".into(), to: "/p/b".into() }));
        h.pop();
        assert_eq!(h.last_inverse(), Some(Move { from: "/p/d/a".into(), to: "/p/a".into() }));
        h.pop();
        assert!(h.is_empty());
    }

    #[test]
    fn 标签重排_移到目标下标() {
        let mut v = vec!['a', 'b', 'c', 'd'];
        reorder(&mut v, 0, 2);
        assert_eq!(v, vec!['b', 'c', 'a', 'd']);
        reorder(&mut v, 3, 1);
        assert_eq!(v, vec!['b', 'd', 'c', 'a']);
        reorder(&mut v, 1, 1);
        reorder(&mut v, 9, 0);
        assert_eq!(v, vec!['b', 'd', 'c', 'a']);
    }

    #[test]
    fn 标签重排后下标重映射_和真实重排结果一致() {
        // 穷举：对每个 (from, to) 和每个原下标 i，remap 的结果必须等于元素在重排后向量里的位置
        for n in 1..6usize {
            for from in 0..n {
                for to in 0..n {
                    let mut v: Vec<usize> = (0..n).collect();
                    reorder(&mut v, from, to);
                    for i in 0..n {
                        let pos = v.iter().position(|&x| x == i).unwrap();
                        assert_eq!(remap_index(i, from, to), pos, "n={n} from={from} to={to} i={i}");
                    }
                }
            }
        }
    }

    #[test]
    fn 分屏落点_四个边缘() {
        // 1000x800，短边 800 × 0.2 = 160
        assert_eq!(split_zone(50., 400., 1000., 800., 0.2), Some(Side::Left));
        assert_eq!(split_zone(950., 400., 1000., 800., 0.2), Some(Side::Right));
        assert_eq!(split_zone(500., 400., 1000., 800., 0.2), None, "中间不分屏");
        assert_eq!(split_zone(500., 50., 1000., 800., 0.2), Some(Side::Top), "上边缘 = 上下拆分，新窗格在上");
        assert_eq!(split_zone(500., 750., 1000., 800., 0.2), Some(Side::Bottom), "下边缘 = 上下拆分，新窗格在下");
        // 靠近左边缘但更靠近上边缘：取最近的边（上）
        assert_eq!(split_zone(100., 30., 1000., 800., 0.2), Some(Side::Top));
        assert_eq!(split_zone(30., 100., 1000., 800., 0.2), Some(Side::Left));
        // 刚好在阈值上不算
        assert_eq!(split_zone(160., 400., 1000., 800., 0.2), None);
    }

    #[test]
    fn 拆分方向与窗格顺序() {
        assert!(Side::Top.is_vertical() && Side::Bottom.is_vertical());
        assert!(!Side::Left.is_vertical() && !Side::Right.is_vertical());
        // 被拖的标签：左 / 上 → 第一个窗格；右 / 下 → 第二个窗格
        assert!(Side::Left.dragged_first() && Side::Top.dragged_first());
        assert!(!Side::Right.dragged_first() && !Side::Bottom.dragged_first());
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("quill-dnd-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn 复制文件和文件夹_保留名字_递归() {
        let d = tmp("copy");
        std::fs::create_dir_all(d.join("from/sub")).unwrap();
        std::fs::write(d.join("from/a.txt"), "A").unwrap();
        std::fs::write(d.join("from/sub/b.txt"), "B").unwrap();
        std::fs::write(d.join("one.txt"), "1").unwrap();
        std::fs::create_dir_all(d.join("to")).unwrap();
        let p = copy_into(&d.join("one.txt"), &d.join("to")).unwrap();
        assert_eq!(p, d.join("to/one.txt"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "1");
        let q = copy_into(&d.join("from"), &d.join("to")).unwrap();
        assert_eq!(std::fs::read_to_string(q.join("sub/b.txt")).unwrap(), "B");
        assert_eq!(std::fs::read_to_string(q.join("a.txt")).unwrap(), "A");
        assert!(d.join("one.txt").exists() && d.join("from/a.txt").exists(), "复制不能动原件");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 复制遇到同名不覆盖_也不能复制进自己() {
        let d = tmp("dup");
        std::fs::create_dir_all(d.join("to")).unwrap();
        std::fs::write(d.join("a.txt"), "new").unwrap();
        std::fs::write(d.join("to/a.txt"), "old").unwrap();
        let e = copy_into(&d.join("a.txt"), &d.join("to")).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(d.join("to/a.txt")).unwrap(), "old", "已有文件不能被覆盖");
        std::fs::create_dir_all(d.join("self/inner")).unwrap();
        assert!(copy_into(&d.join("self"), &d.join("self/inner")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 外部拖入分类_文件_文件夹_不存在的丢掉() {
        let d = tmp("ext");
        std::fs::create_dir_all(d.join("dir")).unwrap();
        std::fs::write(d.join("f.txt"), "x").unwrap();
        let plan = external_plan(&[d.join("f.txt"), d.join("dir"), d.join("gone.txt")]);
        assert_eq!(plan, ExternalPlan { files: vec![d.join("f.txt")], dirs: vec![d.join("dir")] });
        let _ = std::fs::remove_dir_all(&d);
    }
}
