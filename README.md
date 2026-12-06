# Quill

用对话改代码的编辑器，Rust + GPUI。每一处 AI 改动都以 diff 展示，可逐块接受或拒绝。

## 背景

起因是对现有 AI 编辑器的界面不满意：想要一个界面更克制、AI 的每一处改动都以 diff 逐块审阅的编辑器，所以用 GPUI 自己做了一个。

## 界面

左边是项目文件和编辑器，右边是对话。回复里的代码块有「应用」按钮，点了改动进入逐块审阅。

![对话：描述需求，回复里的代码块可以一键应用](screenshots/chat.jpg)

![命令面板：⇧⌘P 列出全部命令与快捷键](screenshots/palette.jpg)

*（截图在隔离的临时目录里、用一个演示项目截取。没填 API Key，所以是演示模式，回复是内置的示例回复。）*

## 功能

- **对话改代码**：⌘L 呼出对话，`@` 引用文件；回复里的代码块可「应用」（⇧⌘↵ 应用最近一个），改动进入逐块审阅
- **就地改写**：选中代码后 ⌘K / Ctrl+Enter
- **编辑器基础**：⌘P 跳转文件 · ⇧⌘P 命令面板 · ⇧⌘F 项目搜索 · ⌘J 终端；tree-sitter 语法高亮、符号大纲、Git 暂存与提交
- **模型服务三选一**（设置里切换）：
  - Anthropic
  - OpenAI 兼容接口
  - Claude Code：Quill 作为 ACP（Agent Client Protocol）客户端，启动本机 Claude Code 适配器，沿用本机登录，不需要填 Key
- 不填 Key 时进入演示模式

## 状态

早期版本（0.1），只在 macOS 上开发和测试，界面和配置格式还会变。欢迎提 Issue。

## 构建

需要 macOS 和 Rust 1.85 以上（edition 2024）。

```bash
cargo run --release
```

使用 Claude Code 后端时，本机需要已安装并登录 Claude Code，以及 Node.js（适配器默认通过 `npx` 启动，命令可在设置里改）。

## 许可

MIT 或 Apache-2.0 双协议，任选其一（见 `LICENSE-MIT`、`LICENSE-APACHE`）。
