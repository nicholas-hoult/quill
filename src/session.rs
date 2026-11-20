//! 重启后恢复已打开的标签（#18）：每个项目一份会话文件，记标签顺序、固定数量、激活的标签、分屏。
//! 对标 Zed（commit 72ff4e05）`workspace/src/persistence/model.rs` 的 `SerializedPane`：按顺序存标签 +
//! `pinned_count`（固定标签排在最前），恢复时打不开的文件直接跳过，固定数量只数「前 N 个里恢复成功的」。
//! 为什么单独测：这些规则错了，界面上的表现是——重启后固定标签变成了别的标签、已删除的文件弹错误、
//! 激活的标签不是上次那个、分屏恢复成两个相同的标签、会话文件损坏时整个应用起不来。

use serde::{Deserialize, Serialize};

/// 一个项目最多恢复多少个标签（防止会话文件被撑大、启动时一口气开几百个文件）
pub const MAX_TABS: usize = 50;

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Split {
    /// 第一个窗格（左 / 上）
    pub left: String,
    /// 第二个窗格（右 / 下）
    pub right: String,
    pub focus_right: bool,
    /// 上下叠放（旧会话文件没有这个字段，当作左右并排）
    #[serde(default)]
    pub down: bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Saved {
    /// 标签的绝对路径，按标签栏顺序
    #[serde(default)]
    pub tabs: Vec<String>,
    /// 前几个是固定标签
    #[serde(default)]
    pub pinned_count: usize,
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub split: Option<Split>,
}

/// 恢复计划：下标都指向 `tabs`
#[derive(Debug, PartialEq)]
pub struct Plan {
    pub tabs: Vec<String>,
    pub pinned_count: usize,
    pub active: Option<usize>,
    pub split: Option<PlanSplit>,
}

/// 下标都指向 `Plan.tabs`；`second` 是第二个窗格（右 / 下）
#[derive(Debug, PartialEq)]
pub struct PlanSplit { pub first: usize, pub second: usize, pub focus_second: bool, pub down: bool }

pub fn encode(s: &Saved) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// 会话文件损坏 / 不是 JSON → `None`（当作没有会话，不报错）
pub fn decode(text: &str) -> Option<Saved> {
    serde_json::from_str(text).ok()
}

/// 把存下来的会话变成可执行的恢复计划：
/// * 不存在的文件跳过、重复的只留第一个、最多 `MAX_TABS` 个；
/// * 固定数量 = 原来前 `pinned_count` 个里还活着的个数（Zed 同）；
/// * 激活的标签找不到就用最后一个；
/// * 分屏要求两侧都还在、互不相同；有分屏时激活的标签 = 焦点窗格的标签（`active` 始终等于聚焦窗格）。
pub fn plan(saved: &Saved, exists: impl Fn(&str) -> bool) -> Plan {
    let mut tabs: Vec<String> = vec![];
    let mut alive_in_pinned = 0;
    for (i, p) in saved.tabs.iter().enumerate() {
        if tabs.len() >= MAX_TABS { break; }
        if tabs.contains(p) || !exists(p) { continue; }
        tabs.push(p.clone());
        if i < saved.pinned_count { alive_in_pinned += 1; }
    }
    let ix = |p: &str| tabs.iter().position(|t| t == p);
    let split = saved.split.as_ref().and_then(|s| {
        let (l, r) = (ix(&s.left)?, ix(&s.right)?);
        (l != r).then_some(PlanSplit { first: l, second: r, focus_second: s.focus_right, down: s.down })
    });
    let active = match (&split, saved.active.as_deref().and_then(ix)) {
        (Some(sp), _) => Some(if sp.focus_second { sp.second } else { sp.first }),
        (None, Some(a)) => Some(a),
        (None, None) => tabs.len().checked_sub(1),
    };
    Plan { pinned_count: alive_in_pinned, tabs, active, split }
}

/// 项目路径 → 会话文件名（FNV-1a 64 位，稳定、不含路径里的特殊字符）
pub fn key(root: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in root.trim_end_matches('/').bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(tabs: &[&str], pinned: usize, active: Option<&str>) -> Saved {
        Saved { tabs: tabs.iter().map(|s| s.to_string()).collect(), pinned_count: pinned, active: active.map(String::from), split: None }
    }
    fn all(_: &str) -> bool { true }

    #[test]
    fn 编码解码往返一致() {
        let mut s = saved(&["/p/a.rs", "/p/b.rs"], 1, Some("/p/b.rs"));
        s.split = Some(Split { left: "/p/a.rs".into(), right: "/p/b.rs".into(), focus_right: true, down: true });
        assert_eq!(decode(&encode(&s)), Some(s));
    }

    #[test]
    fn 会话文件损坏或为空_当作没有会话() {
        assert_eq!(decode(""), None);
        assert_eq!(decode("{ 不是 json"), None);
        assert_eq!(decode("[1,2,3]"), None);
        // 字段缺失用默认值（旧版本 / 手改的文件不会让应用起不来）
        assert_eq!(decode("{}"), Some(Saved::default()));
        assert_eq!(decode(r#"{"tabs":["/p/a.rs"]}"#), Some(saved(&["/p/a.rs"], 0, None)));
    }

    #[test]
    fn 旧会话文件没有方向字段_当作左右并排() {
        let old = r#"{"tabs":["/p/a","/p/b"],"pinned_count":0,"active":"/p/b","split":{"left":"/p/a","right":"/p/b","focus_right":true}}"#;
        let s = decode(old).expect("旧格式要能读");
        assert_eq!(s.split.as_ref().map(|x| x.down), Some(false));
    }

    #[test]
    fn 原样恢复顺序_固定数量_激活标签() {
        let p = plan(&saved(&["/p/a", "/p/b", "/p/c"], 2, Some("/p/b")), all);
        assert_eq!(p, Plan { tabs: vec!["/p/a".into(), "/p/b".into(), "/p/c".into()], pinned_count: 2, active: Some(1), split: None });
    }

    #[test]
    fn 已删除的文件跳过_固定数量只数前几个里活着的() {
        // a、b 固定，b 已被删除：固定只剩 a，c 不能因为下标顶上来而变成固定
        let p = plan(&saved(&["/p/a", "/p/b", "/p/c"], 2, Some("/p/c")), |f| f != "/p/b");
        assert_eq!(p.tabs, vec!["/p/a".to_string(), "/p/c".to_string()]);
        assert_eq!(p.pinned_count, 1);
        assert_eq!(p.active, Some(1));
    }

    #[test]
    fn 激活的标签已不存在_用最后一个() {
        let p = plan(&saved(&["/p/a", "/p/b", "/p/c"], 0, Some("/p/gone")), |f| f != "/p/gone");
        assert_eq!(p.active, Some(2));
        let p = plan(&saved(&["/p/a", "/p/b"], 0, None), all);
        assert_eq!(p.active, Some(1), "没记激活标签也用最后一个");
    }

    #[test]
    fn 全都不存在或没有标签_没有激活() {
        let p = plan(&saved(&["/p/a"], 1, Some("/p/a")), |_| false);
        assert_eq!(p, Plan { tabs: vec![], pinned_count: 0, active: None, split: None });
        assert_eq!(plan(&Saved::default(), all).active, None);
    }

    #[test]
    fn 重复的标签只留第一个() {
        let p = plan(&saved(&["/p/a", "/p/b", "/p/a"], 3, None), all);
        assert_eq!(p.tabs, vec!["/p/a".to_string(), "/p/b".to_string()]);
        assert_eq!(p.pinned_count, 2);
    }

    #[test]
    fn 最多恢复_max_tabs_个() {
        let many: Vec<String> = (0..MAX_TABS + 20).map(|i| format!("/p/f{i}")).collect();
        let refs: Vec<&str> = many.iter().map(|s| s.as_str()).collect();
        let p = plan(&saved(&refs, 0, None), all);
        assert_eq!(p.tabs.len(), MAX_TABS);
        assert_eq!(p.tabs[0], "/p/f0");
    }

    #[test]
    fn 分屏两侧都在才恢复_激活标签跟随焦点窗格() {
        let mut s = saved(&["/p/a", "/p/b", "/p/c"], 0, Some("/p/c"));
        s.split = Some(Split { left: "/p/a".into(), right: "/p/b".into(), focus_right: true, down: false });
        let p = plan(&s, all);
        assert_eq!(p.split, Some(PlanSplit { first: 0, second: 1, focus_second: true, down: false }));
        assert_eq!(p.active, Some(1), "active 始终等于聚焦窗格的标签，不能是分屏外的 c");
        s.split.as_mut().unwrap().focus_right = false;
        assert_eq!(plan(&s, all).active, Some(0));
        // 上下拆分：方向原样带回
        s.split.as_mut().unwrap().down = true;
        assert_eq!(plan(&s, all).split, Some(PlanSplit { first: 0, second: 1, focus_second: false, down: true }));
        // 一侧的文件没了：不分屏，激活标签按原来记的
        let p = plan(&s, |f| f != "/p/b");
        assert_eq!(p.split, None);
        assert_eq!(p.active, Some(1), "c 在去掉 b 之后下标是 1");
    }

    #[test]
    fn 分屏两侧是同一个标签_不恢复分屏() {
        let mut s = saved(&["/p/a", "/p/b"], 0, Some("/p/a"));
        s.split = Some(Split { left: "/p/a".into(), right: "/p/a".into(), focus_right: false, down: false });
        assert_eq!(plan(&s, all).split, None);
    }

    #[test]
    fn 会话文件名稳定_不同项目不同_忽略结尾斜杠() {
        assert_eq!(key("/Users/me/proj"), key("/Users/me/proj"));
        assert_eq!(key("/Users/me/proj"), key("/Users/me/proj/"));
        assert_ne!(key("/Users/me/proj"), key("/Users/me/proj2"));
        assert_eq!(key("/x").len(), 16);
        assert!(key("/带 空格/中文").chars().all(|c| c.is_ascii_hexdigit()));
    }
}
