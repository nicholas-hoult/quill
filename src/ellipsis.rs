//! 文字截断加省略号。GPUI 0.2.2 的 `truncate()` 在 flex 布局里不出省略号（首轮测量没有确定宽度，结果被缓存），
//! 所以文件树 / 标签里的长文件名只是被硬切、看不出被截断了。这里自己量宽度、自己加「…」。
//! 为什么单独测：这个判定错了，界面上的表现是——短名字也被加了省略号、截断后还是超宽、中文 / emoji 被切成半个字符导致 panic。

const ELLIPSIS: &str = "…";

/// 把 `text` 缩到不超过 `max_w`（`measure` 返回一段文字的渲染宽度）：放得下就原样返回，
/// 放不下就取最长的前缀 + 「…」。连「…」都放不下返回空串。按字符边界切，不会切坏多字节字符。
pub fn ellipsize(text: &str, max_w: f32, measure: impl Fn(&str) -> f32) -> String {
    if text.is_empty() || measure(text) <= max_w { return text.to_string(); }
    // 每个字符的起点：前 k 个字符 = text[..starts[k]]（k = 0 → 空前缀；k 最大取 n - 1，因为整段已经放不下）
    let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let fits = |k: usize| measure(&format!("{}{ELLIPSIS}", &text[..starts[k]])) <= max_w;
    if !fits(0) { return String::new(); }
    // 宽度随 k 单调增加：二分找最大的 k
    let (mut lo, mut hi) = (0usize, starts.len() - 1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(mid) { lo = mid } else { hi = mid - 1 }
    }
    format!("{}{ELLIPSIS}", &text[..starts[lo]])
}

/// 路径类文字的省略：保留结尾、前面用「…」（`…/long/dir/file.rs`），目录的末几级比开头更有用。
pub fn ellipsize_start(text: &str, max_w: f32, measure: impl Fn(&str) -> f32) -> String {
    if text.is_empty() || measure(text) <= max_w { return text.to_string(); }
    // 第 k 个字符起的后缀 = text[starts[k]..]；k 从 1 起（整段放不下，去掉第 0 个字符起步）
    let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let n = starts.len();
    let fits = |k: usize| measure(&format!("{ELLIPSIS}{}", &text[starts[k]..])) <= max_w;
    if !fits(n - 1) { return if measure(ELLIPSIS) <= max_w { ELLIPSIS.to_string() } else { String::new() }; } // 连最后一个字符都放不下
    // 宽度随 k 增大而减小：二分找最小的 k（保留最多字符）
    let (mut lo, mut hi) = (1usize, n - 1);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if fits(mid) { hi = mid } else { lo = mid + 1 }
    }
    format!("{ELLIPSIS}{}", &text[starts[lo]..])
}

#[cfg(test)]
mod tests {
    use super::ellipsize;

    /// 假的量宽：ASCII 和省略号每个 8，其它（中文等）每个 16
    fn m(s: &str) -> f32 { s.chars().map(|c| if c.is_ascii() || c == '…' { 8.0 } else { 16.0 }).sum() }

    #[test]
    fn 放得下就原样() {
        assert_eq!(ellipsize("short.txt", 200., m), "short.txt");
        assert_eq!(ellipsize("abcde", 40., m), "abcde", "刚好等于上限也放得下");
        assert_eq!(ellipsize("", 10., m), "");
    }

    #[test]
    fn 放不下_取最长前缀加省略号_且不超宽() {
        let r = ellipsize("this_is_a_very_long_name.rs", 100., m);
        assert!(r.ends_with('…'), "{r}");
        assert!(m(&r) <= 100., "截断后仍超宽：{r} = {}", m(&r));
        assert_eq!(r, "this_is_a_v…", "100 宽 = 11 个 ASCII 字符（88）+ …（8）= 96；12 个则 104 超宽");
    }

    #[test]
    fn 中文按字符边界切_不会切坏() {
        let r = ellipsize("中文文件名也要能正常显示", 70., m);
        assert!(r.ends_with('…'));
        assert!(m(&r) <= 70., "{r}");
        assert_eq!(r, "中文文…", "70 宽放得下 3 个中文（48）+ …（8）= 56，4 个则 72 超宽");
    }

    #[test]
    fn 混合文字与_emoji() {
        let r = ellipsize("a🎉b🎉c🎉d🎉", 50., m);
        assert!(m(&r) <= 50., "{r}");
        assert!(r.is_char_boundary(r.len()));
    }

    #[test]
    fn 宽度极小_只剩省略号或空() {
        assert_eq!(ellipsize("abcdef", 8., m), "…", "刚好放一个省略号");
        assert_eq!(ellipsize("abcdef", 7., m), "", "连省略号都放不下");
        assert_eq!(ellipsize("abcdef", 0., m), "");
        assert_eq!(ellipsize("abcdef", -5., m), "");
    }

    #[test]
    fn 单个字符的长名字() {
        assert_eq!(ellipsize("中", 10., m), "…", "一个中文 16 > 10，只能省略号");
        assert_eq!(ellipsize("中", 16., m), "中");
    }
    #[test]
    fn 路径省略_保留结尾() {
        use super::ellipsize_start;
        assert_eq!(ellipsize_start("src/a.rs", 200., m), "src/a.rs");
        let r = ellipsize_start("very/long/dir/path/file.rs", 100., m);
        assert!(r.starts_with('…') && r.ends_with("file.rs"), "{r}");
        assert!(m(&r) <= 100., "{r}");
        assert_eq!(r, "…ath/file.rs", "100 宽 = … + 11 个字符 = 96；再多一个 104 超宽");
        assert_eq!(ellipsize_start("abcdef", 8., m), "…", "只放得下省略号");
        assert_eq!(ellipsize_start("abcdef", 7., m), "");
        assert_eq!(ellipsize_start("目录/中文/文件名.md", 60., m), "…名.md", "…（8）+ 名（16）+ .md（24）= 48；再加「件」就 64 超宽，中文后缀按字符边界");
    }
}
