//! 解析模型回复里的 Markdown 围栏代码块。回复边流式边解析，围栏可能没闭合、info 串写法不统一；
//! 解析错了，UI 上表现为「应用」按钮找不到目标文件，或半截代码被当成正文。

#[derive(Clone, Debug, PartialEq, Default)]
pub struct CodeBlock {
    pub lang: String,
    pub path: Option<String>,
    pub code: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Text(String),
    Code { block: CodeBlock, closed: bool },
}

/// 支持 `ts path=a/b.ts`、`ts:a/b.ts`、`path="a b.ts"`、`a/b.ts`、`python`。
pub fn parse_info(info: &str) -> (String, Option<String>) {
    let s = info.trim();
    if s.is_empty() {
        return (String::new(), None);
    }
    let first = s.split_whitespace().next().unwrap_or("");
    for key in ["path=", "file=", "filename="] {
        if let Some(i) = s.find(key) {
            if i == 0 || s.as_bytes()[i - 1] == b' ' {
                let rest = &s[i + key.len()..];
                let path = if let Some(r) = rest.strip_prefix('"') {
                    r.split('"').next().unwrap_or("").to_string()
                } else {
                    rest.split_whitespace().next().unwrap_or("").to_string()
                };
                let lang = if first.contains('=') { String::new() } else { first.to_string() };
                return (lang, Some(path));
            }
        }
    }
    if let Some((l, p)) = first.split_once(':') {
        if !l.is_empty() && !p.is_empty() && l.chars().all(|c| c.is_alphanumeric() || "+#-".contains(c)) {
            return (l.to_string(), Some(p.to_string()));
        }
    }
    let looks_path = first.contains('/') || first.rsplit_once('.').map(|(_, e)| !e.is_empty() && e.chars().all(|c| c.is_alphanumeric())).unwrap_or(false);
    if looks_path { (String::new(), Some(first.to_string())) } else { (first.to_string(), None) }
}

/// 点「应用」时有没有落点：代码块自己带路径，或者当前打开了某个文件。
/// 都没有就不能标「已应用」（以前先标了再报「没有可应用的目标文件」，之后打开文件也没法重试）。
pub fn has_apply_target(block_path: Option<&str>, active_file: Option<&str>) -> bool {
    block_path.is_some() || active_file.is_some()
}

/// 发消息时附带哪些引用（输入框上方的 chip）：当前文件（用户点 × 去掉过的不带）、手动加的引用、文本里 @ 到的文件，去重、保持这个顺序。
/// `dropped` 只影响「当前文件」：手动加的 / @ 的是用户明确要的，不受它影响。
pub fn compose_attachments(active: Option<&str>, dropped: &[String], extra: &[String], mentions: Vec<String>) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    if let Some(a) = active { if !dropped.iter().any(|d| d == a) { v.push(a.to_string()); } }
    for e in extra { if !v.contains(e) { v.push(e.clone()); } }
    for m in mentions { if !v.contains(&m) { v.push(m); } }
    v
}

/// 这个 chip 能不能用 × 去掉：当前文件和手动加的引用可以；只靠文本里 `@文件` 带进来的要改文本，不提供 ×。
pub fn chip_removable(path: &str, active: Option<&str>, extra: &[String]) -> bool {
    active == Some(path) || extra.iter().any(|e| e == path)
}

pub fn parse_segments(md: &str) -> Vec<Segment> {
    let mut out = vec![];
    let mut text: Vec<&str> = vec![];
    let mut code: Option<Vec<&str>> = None;
    let mut info = String::new();
    let flush = |text: &mut Vec<&str>, out: &mut Vec<Segment>| {
        let t = text.join("\n");
        let t = t.trim_matches('\n');
        if !t.trim().is_empty() { out.push(Segment::Text(t.to_string())); }
        text.clear();
    };
    for line in md.split('\n') {
        match &mut code {
            None => {
                if let Some(rest) = line.strip_prefix("```") {
                    flush(&mut text, &mut out);
                    code = Some(vec![]);
                    info = rest.to_string();
                } else { text.push(line); }
            }
            Some(c) => {
                if line.trim_end() == "```" {
                    let (lang, path) = parse_info(&info);
                    out.push(Segment::Code { block: CodeBlock { lang, path, code: c.join("\n") }, closed: true });
                    code = None;
                } else { c.push(line); }
            }
        }
    }
    if let Some(c) = code {
        let (lang, path) = parse_info(&info);
        out.push(Segment::Code { block: CodeBlock { lang, path, code: c.join("\n") }, closed: false });
    } else { flush(&mut text, &mut out); }
    out
}

/// 第一个代码块的内容（Inline Assist 用），流式中未闭合也返回已有部分。
pub fn first_code(md: &str) -> Option<String> {
    parse_segments(md).into_iter().find_map(|s| match s { Segment::Code { block, .. } => Some(block.code), _ => None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_串的几种写法() {
        assert_eq!(parse_info("ts path=src/a.ts"), ("ts".into(), Some("src/a.ts".into())));
        assert_eq!(parse_info("rust:src/main.rs"), ("rust".into(), Some("src/main.rs".into())));
        assert_eq!(parse_info("path=\"a b/c.py\""), ("".into(), Some("a b/c.py".into())));
        assert_eq!(parse_info("src/x.css"), ("".into(), Some("src/x.css".into())));
        assert_eq!(parse_info("python"), ("python".into(), None));
        assert_eq!(parse_info(""), ("".into(), None));
    }

    #[test]
    fn 文本与代码块交错() {
        let s = parse_segments("先说明\n\n```ts path=a.ts\nlet x = 1\n```\n\n结束");
        assert_eq!(s.len(), 3);
        match &s[1] {
            Segment::Code { block, closed } => {
                assert_eq!(block.path.as_deref(), Some("a.ts"));
                assert_eq!(block.code, "let x = 1");
                assert!(*closed);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn 流式中未闭合的围栏() {
        let s = parse_segments("好的：\n```js\nconsole.l");
        match s.last().unwrap() { Segment::Code { closed, .. } => assert!(!closed), _ => panic!() }
        assert_eq!(first_code("```js\nab").as_deref(), Some("ab"));
        assert_eq!(first_code("纯文字"), None);
    }
    #[test]
    fn 应用的落点_块带路径或当前有打开的文件() {
        assert!(has_apply_target(Some("src/a.rs"), None), "块自带路径：即使没打开文件也能应用（会新建 / 打开）");
        assert!(has_apply_target(None, Some("src/b.rs")), "没路径但当前打开了文件：应用到当前文件");
        assert!(has_apply_target(Some("a.rs"), Some("b.rs")));
        assert!(!has_apply_target(None, None), "两者都没有：没落点，不能标已应用");
    }
    #[test]
    fn 附带引用_当前文件被去掉就不带_其余不受影响() {
        let d = vec!["a.rs".to_string()];
        assert_eq!(compose_attachments(Some("a.rs"), &[], &[], vec![]), vec!["a.rs"]);
        assert_eq!(compose_attachments(Some("a.rs"), &d, &[], vec![]), Vec::<String>::new(), "去掉了当前文件：不带");
        assert_eq!(compose_attachments(Some("b.rs"), &d, &[], vec![]), vec!["b.rs"], "切到别的文件：照常带");
        // 手动加的 / @ 的，即使和被去掉的当前文件同名也要带（用户明确要的）
        assert_eq!(compose_attachments(Some("a.rs"), &d, &["a.rs".into()], vec![]), vec!["a.rs"]);
        assert_eq!(compose_attachments(Some("a.rs"), &d, &[], vec!["a.rs".into(), "c.rs".into()]), vec!["a.rs", "c.rs"]);
    }

    #[test]
    fn 附带引用_去重并保持顺序() {
        let v = compose_attachments(Some("a.rs"), &[], &["b.rs".into(), "a.rs".into()], vec!["b.rs".into(), "c.rs".into()]);
        assert_eq!(v, vec!["a.rs", "b.rs", "c.rs"]);
        assert!(compose_attachments(None, &[], &[], vec![]).is_empty());
    }

    #[test]
    fn 哪些_chip_能去掉() {
        assert!(chip_removable("a.rs", Some("a.rs"), &[]), "当前文件");
        assert!(chip_removable("b.rs", Some("a.rs"), &["b.rs".to_string()]), "手动加的引用");
        assert!(!chip_removable("c.rs", Some("a.rs"), &["b.rs".to_string()]), "只靠 @ 文本带进来的不提供 ×");
        assert!(!chip_removable("a.rs", None, &[]));
    }
}
