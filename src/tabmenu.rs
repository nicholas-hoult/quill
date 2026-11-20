//! 标签页右键菜单的纯逻辑（#16）：各种「关闭…」的范围、固定标签的位置规则、相对路径、文件树定位要展开的目录。
//! 为什么单独测：这些判定错了，界面上的表现是——「关闭其他」把固定标签也关了、关到有未保存修改的标签丢数据、
//! 固定的标签被拖到未固定区后顺序错乱、「复制相对路径」复制出项目外的怪路径、定位到文件树却没展开上级目录。
//! 对标 Zed（commit 72ff4e05）`workspace/src/pane.rs` 的 tab 右键菜单（close_other_items / close_items_to_the_left /
//! close_clean_items / pin_tab_at / unpin_tab_at）：批量关闭不含固定标签；固定标签排在最左。

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CloseKind { Others, Left, Right, Clean, All }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabInfo {
    pub pinned: bool,
    /// 有未保存的修改（或正在审阅 AI 改动）：批量关闭时跳过，免得丢数据
    pub dirty: bool,
}

/// 这类关闭「想关」的标签下标（升序）：不含固定标签，**含**有未保存修改的（用来判断菜单项是否可用）。
pub fn close_candidates(kind: CloseKind, ix: usize, tabs: &[TabInfo]) -> Vec<usize> {
    (0..tabs.len())
        .filter(|&i| !tabs[i].pinned)
        .filter(|&i| match kind {
            CloseKind::Others => i != ix,
            CloseKind::Left => i < ix,
            CloseKind::Right => i > ix,
            CloseKind::Clean => !tabs[i].dirty,
            CloseKind::All => true,
        })
        .collect()
}

/// 实际要关的标签（升序）和因有未保存修改而跳过的个数。
/// 「关闭已保存的」本来就只含没改动的，所以不会有跳过。
pub fn close_plan(kind: CloseKind, ix: usize, tabs: &[TabInfo]) -> (Vec<usize>, usize) {
    let all = close_candidates(kind, ix, tabs);
    let (dirty, clean): (Vec<usize>, Vec<usize>) = all.into_iter().partition(|&i| tabs[i].dirty);
    (clean, dirty.len())
}

/// 固定后标签应该在的位置：固定区的末尾（固定标签都排在最左）。
pub fn pin_target(pinned_count: usize) -> usize { pinned_count }

/// 取消固定后标签应该在的位置：未固定区的开头（取消后固定数少 1）。
pub fn unpin_target(pinned_count: usize) -> usize { pinned_count.saturating_sub(1) }

/// 拖动重排时把目标位置夹在原来所在的分组里：固定标签只能在固定区内换位置，未固定的只能在未固定区。
pub fn clamp_to_group(from: usize, to: usize, pinned_count: usize) -> usize {
    if from < pinned_count { to.min(pinned_count.saturating_sub(1)) } else { to.max(pinned_count) }
}

/// 项目内的相对路径；不在项目里返回 `None`（菜单里「复制相对路径」置灰）。
pub fn relative_to(root: &str, abs: &str) -> Option<String> {
    let rest = abs.strip_prefix(root)?;
    let rest = if root.ends_with('/') { rest } else { rest.strip_prefix('/')? };
    if rest.is_empty() { None } else { Some(rest.to_string()) }
}

/// 在文件树里定位一个文件要展开的目录：从项目根往下、到文件所在目录为止（不含根、不含文件本身）。
pub fn dirs_to_expand(root: &str, abs: &str) -> Vec<String> {
    let Some(rel) = relative_to(root, abs) else { return vec![] };
    let base = root.trim_end_matches('/');
    let parts: Vec<&str> = rel.split('/').collect();
    let mut out = vec![];
    let mut cur = base.to_string();
    for p in &parts[..parts.len() - 1] {
        cur = format!("{cur}/{p}");
        out.push(cur.clone());
    }
    out
}

/// 标签在「可滚动区」里的下标：固定标签固定在标签栏左侧、不在滚动区里，没有下标。
/// 对标 Zed `Pane::update_active_tab`：`scroll_to_item(index - pinned_tab_count)`，固定标签不触发滚动。
pub fn scroll_index(i: usize, pinned_count: usize) -> Option<usize> {
    if i < pinned_count { None } else { Some(i - pinned_count) }
}

/// 同名标签的区分提示：文件名和别的标签重复时，给出所在目录（相对项目根；就在根目录给「项目根」；
/// 在项目外给上级目录的名字）；名字唯一返回 `None`。标签栏和「所有标签」列表共用。
pub fn tab_hints(root: &str, paths: &[&str]) -> Vec<Option<String>> {
    let name = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    paths.iter().map(|p| {
        let n = name(p);
        if paths.iter().filter(|q| name(q) == n).count() < 2 { return None; }
        let dir = p.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let root_trim = root.trim_end_matches('/');
        Some(if dir == root_trim { "项目根".to_string() }
             else if let Some(rel) = relative_to(root, dir) { rel }
             else { dir.rsplit('/').next().unwrap_or(dir).to_string() })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(pinned: bool, dirty: bool) -> TabInfo { TabInfo { pinned, dirty } }
    fn plain(n: usize) -> Vec<TabInfo> { vec![t(false, false); n] }

    #[test]
    fn 关闭其他_不含自己() {
        assert_eq!(close_candidates(CloseKind::Others, 2, &plain(5)), vec![0, 1, 3, 4]);
        assert_eq!(close_candidates(CloseKind::Others, 0, &plain(1)), Vec::<usize>::new(), "只有一个标签：没有可关的，菜单项置灰");
    }

    #[test]
    fn 关闭左侧和右侧_以右键的标签为界() {
        assert_eq!(close_candidates(CloseKind::Left, 2, &plain(5)), vec![0, 1]);
        assert_eq!(close_candidates(CloseKind::Right, 2, &plain(5)), vec![3, 4]);
        assert!(close_candidates(CloseKind::Left, 0, &plain(5)).is_empty(), "第一个标签没有左侧");
        assert!(close_candidates(CloseKind::Right, 4, &plain(5)).is_empty(), "最后一个标签没有右侧");
    }

    #[test]
    fn 批量关闭都不含固定标签() {
        // 0、1 固定
        let tabs = vec![t(true, false), t(true, false), t(false, false), t(false, false), t(false, false)];
        assert_eq!(close_candidates(CloseKind::Others, 3, &tabs), vec![2, 4]);
        assert_eq!(close_candidates(CloseKind::Left, 3, &tabs), vec![2]);
        assert_eq!(close_candidates(CloseKind::Right, 2, &tabs), vec![3, 4]);
        assert_eq!(close_candidates(CloseKind::All, 3, &tabs), vec![2, 3, 4]);
        assert_eq!(close_candidates(CloseKind::Clean, 3, &tabs), vec![2, 3, 4]);
        // 右键点的是固定标签：关闭其他也不关别的固定标签
        assert_eq!(close_candidates(CloseKind::Others, 0, &tabs), vec![2, 3, 4]);
    }

    #[test]
    fn 关闭已保存的_不含有修改的() {
        let tabs = vec![t(false, false), t(false, true), t(false, false), t(false, true)];
        assert_eq!(close_candidates(CloseKind::Clean, 0, &tabs), vec![0, 2]);
        assert_eq!(close_plan(CloseKind::Clean, 0, &tabs), (vec![0, 2], 0), "已保存的本来就不含脏标签，没有跳过");
    }

    #[test]
    fn 批量关闭跳过有未保存修改的并计数_不丢数据() {
        let tabs = vec![t(false, false), t(false, true), t(false, false), t(false, true), t(false, false)];
        assert_eq!(close_plan(CloseKind::All, 0, &tabs), (vec![0, 2, 4], 2));
        assert_eq!(close_plan(CloseKind::Others, 2, &tabs), (vec![0, 4], 2));
        assert_eq!(close_plan(CloseKind::Right, 2, &tabs), (vec![4], 1));
        // 全是脏的：什么都不关，但菜单项仍可用（点了会提示原因）
        let all_dirty = vec![t(false, true), t(false, true)];
        assert_eq!(close_plan(CloseKind::All, 0, &all_dirty), (vec![], 2));
        assert!(!close_candidates(CloseKind::All, 0, &all_dirty).is_empty());
    }

    #[test]
    fn 固定和取消固定的目标位置() {
        // 已有 2 个固定：新固定的排在第 3 位（下标 2）
        assert_eq!(pin_target(2), 2);
        assert_eq!(pin_target(0), 0);
        // 取消固定：固定数先减 1，标签排在未固定区开头
        assert_eq!(unpin_target(3), 2);
        assert_eq!(unpin_target(1), 0);
        assert_eq!(unpin_target(0), 0);
    }

    #[test]
    fn 拖动重排不能跨固定分组() {
        // 前 2 个固定
        assert_eq!(clamp_to_group(0, 4, 2), 1, "固定标签拖到未固定区：停在固定区末尾");
        assert_eq!(clamp_to_group(1, 0, 2), 0);
        assert_eq!(clamp_to_group(3, 0, 2), 2, "未固定标签拖到固定区：停在未固定区开头");
        assert_eq!(clamp_to_group(3, 4, 2), 4);
        assert_eq!(clamp_to_group(2, 2, 0), 2, "没有固定标签时不夹");
    }

    #[test]
    fn 相对路径_项目外或就是根时没有() {
        assert_eq!(relative_to("/p", "/p/src/a.rs"), Some("src/a.rs".into()));
        assert_eq!(relative_to("/p/", "/p/src/a.rs"), Some("src/a.rs".into()));
        assert_eq!(relative_to("/p", "/p"), None);
        assert_eq!(relative_to("/p", "/other/a.rs"), None);
        assert_eq!(relative_to("/p", "/p2/a.rs"), None, "前缀相同的兄弟目录不算项目内");
    }

    #[test]
    fn 定位要展开的目录_从根往下到文件所在目录() {
        assert_eq!(dirs_to_expand("/p", "/p/src/ui/a.rs"), vec!["/p/src".to_string(), "/p/src/ui".to_string()]);
        assert!(dirs_to_expand("/p", "/p/a.rs").is_empty(), "文件在根目录：没有要展开的");
        assert!(dirs_to_expand("/p", "/q/src/a.rs").is_empty(), "项目外：不展开");
        assert_eq!(dirs_to_expand("/p/", "/p/src/a.rs"), vec!["/p/src".to_string()]);
    }
    #[test]
    fn 固定标签不在滚动区_未固定的下标要减去固定数() {
        assert_eq!(scroll_index(0, 2), None);
        assert_eq!(scroll_index(1, 2), None);
        assert_eq!(scroll_index(2, 2), Some(0));
        assert_eq!(scroll_index(5, 2), Some(3));
        assert_eq!(scroll_index(3, 0), Some(3));
    }

    #[test]
    fn 同名标签给出所在目录_名字唯一不加() {
        assert_eq!(tab_hints("/p", &["/p/src/a.rs", "/p/src/b.rs"]), vec![None, None]);
        assert_eq!(tab_hints("/p", &["/p/src/mod.rs", "/p/docs/mod.rs", "/p/x.rs"]), vec![Some("src".to_string()), Some("docs".to_string()), None]);
    }

    #[test]
    fn 同名标签_根目录_嵌套目录_项目外() {
        assert_eq!(tab_hints("/p", &["/p/mod.rs", "/p/src/mod.rs"]), vec![Some("项目根".to_string()), Some("src".to_string())]);
        assert_eq!(tab_hints("/p/", &["/p/a/x/mod.rs", "/p/b/x/mod.rs"]), vec![Some("a/x".to_string()), Some("b/x".to_string())]);
        assert_eq!(tab_hints("/p", &["/other/lib/mod.rs", "/p/mod.rs"]), vec![Some("lib".to_string()), Some("项目根".to_string())]);
        assert!(tab_hints("/p", &[]).is_empty());
    }
}
