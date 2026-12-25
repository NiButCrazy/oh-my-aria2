# AGENTS.md — oh-my-aria2 项目记忆

本文件记录项目约定与标准操作流程，后续在本目录工作的 Agent 应遵循。

## 项目要点
- 技术栈：Rust + CPUI `0.4.3` + `cpui-desktop` `0.4.3`（无边框 GUI，自动托管本机 `aria2c` 子进程）。
- 仓库：`https://github.com/NiButCrazy/oh-my-aria2`（公开，`origin` / `master`）。
- 数据目录：所有运行数据（`config.json`、生成的 `aria2.conf`、`session` 等）保存在**最终运行 exe 同级 `data/`** 目录。
- 默认 RPC：`http://127.0.0.1:6800/jsonrpc`（端口 6800、地址 `127.0.0.1`，不要改成 `localhost` 或其他端口）；RPC 密钥持久化在 `data/config.json` 的 `rpc_secret`。
- 外部链接打开：统一走 `src/update.rs` 的 `open_external_url`，使用 `opener` crate（`opener = "0.9.0"`，内部为 Win32 `ShellExecuteW`）。**禁止**改回 `explorer.exe` 或默认的 `open::that()`（会拉 PowerShell，慢且卡 UI）。

## Git 纪律
- 未经用户明确说「提交 / commit」「推送 / push」不得执行 `git commit`、`git push`、`git merge`、`git rebase`。
- 用户只说「提交」时只做本地 commit，不擅自 push。
- 推送 GitHub 使用 `gh` 凭证助手（不修改全局 git config）：
  ```powershell
  git -c credential.helper= -c 'credential.https://github.com.helper=!gh auth git-credential' push origin master
  ```

---

## 发布打包流程（标准 SOP）

当用户要求「发版 / 打 tag 发布 / 打包发布」时，先给简短计划（tag 名、是否推送 master、更新日志要点），等用户确认「开始」后再执行。

### 1. 前置核对
- 从 `Cargo.toml` 读取当前版本号 `x.y.z`，确定 tag 名为 `v{x.y.z}`（带前导 `v`，软件内 `is_newer_version` 与 `fetch_latest_github_release` 均按 `v*` tag 匹配比较）。
- 检查工作区是否干净、本地与远程提交关系（`git status -sb`、`git ls-remote --tags origin`）；若本地领先远程（如本次发版功能已本地 commit 未 push），随发版把对应分支一起推送（计划中需写明）。
- 确认仓库根目录 `aria2c.exe` 存在并记录版本（`& .\aria2c.exe --version`，如 `aria2 version 1.37.0`）。程序运行时优先查找 **exe 同级 `aria2c.exe`**。

### 2. 测试与 Release 构建
- 运行 `cargo test`，必须全部通过（当前 23 项）。
- 运行 `cargo build --release`，确认 `target\release\oh-my-aria2.exe` 已更新且包含待发布改动。
- 若用户正开着 `target\release\oh-my-aria2.exe` 导致覆盖失败：先用 `Rename-Item` 把旧 exe 改名为同目录 `oh-my-aria2.old-<6位hex>.exe`（运行中的进程不受影响），再构建，最后清理临时旧文件；**绝不强杀用户进程**。

### 3. 打 Tag 并推送
- 打附注 tag：`git tag -a v{x.y.z} -m "v{x.y.z} ..."`。
- 推送 `master`（保证分支与 tag 指向一致）和 tag：
  ```powershell
  $gitCred = @('-c', 'credential.helper=', '-c', 'credential.https://github.com.helper=!gh auth git-credential')
  git @gitCred push origin master
  git @gitCred push origin v{x.y.z}
  ```
- 验收：远程 `refs/tags/v{x.y.z}^{}`（附注 tag 解引用后的 commit 哈希）与本地 `git rev-parse HEAD` 一致。

### 4. 打包 ZIP（GUI + aria2c 同级）
- zip 文件名：`oh-my-aria2-v{x.y.z}-windows-x86_64.zip`，保存在项目 `target/` 下（已被 `.gitignore` 忽略）。
- 压缩包内部结构（一层同名顶层文件夹，里面两个 exe 同级，不额外塞源码/敏感本地配置）：
  ```
  oh-my-aria2-v{x.y.z}-windows-x86_64/
    oh-my-aria2.exe
    aria2c.exe
  ```
  （默认配置和默认 Tracker 已通过 `include_str!("../aria2.conf")` 内嵌在二进制里，无需额外打包 `aria2.conf`。）
- 用 PowerShell `Compress-Archive -Path <顶层文件夹路径> -DestinationPath <zip路径> -CompressionLevel Optimal` 压缩。
- 打包临时目录建在 `$env:TEMP\oma-release-*` 下，完成后清理前务必校验完整路径位于 `$env:TEMP` 前缀内。

### 5. 发布 GitHub Release（附更新日志）
- 用 `gh release create` 创建正式版（非 draft、非 prerelease），加 `--verify-tag`：
  ```powershell
  gh release create v{x.y.z} <zip路径> --repo NiButCrazy/oh-my-aria2 --title "v{x.y.z} ..." --notes-file <notes文件路径> --verify-tag
  ```
- 更新日志（`--notes-file` 用 **UTF-8 无 BOM** 编码写入，避免 GitHub 正文开头出现乱码符号）固定结构：
  1. 版本标题与一句话简介（基于 CPUI 0.4.3、自动托管 aria2c）；
  2. **功能亮点 / 更新内容**：首次发版列核心功能；后续版本先用 `git log <上一个tag>..HEAD --oneline` 整理本次实际变更（新功能、修复、性能/体验优化），不写未实现的特性；
  3. **打包内容**：列明 `oh-my-aria2.exe` 版本与内置 `aria2c.exe` 版本（如 `aria2 v1.37.0`）；
  4. **使用说明**：解压保持两 exe 同目录 → 双击运行自动建同级 `data/` → 外部推送地址 `http://127.0.0.1:6800/jsonrpc` 与右上角锁图标复制密钥 → 可在「配置设置 → 软件设置」自定义 aria2c 路径；
  5. 对应 commit / tag 信息。
- 验收：`gh release view v{x.y.z} --repo NiButCrazy/oh-my-aria2 --json tagName,isDraft,isPrerelease,url,assets`，确认 `isDraft=false`、`isPrerelease=false`、zip 资产 `state=uploaded`；并用 `System.IO.Compression.ZipFile` 核对 zip 内恰好是上述两个同级 exe。

### 6. 项目记忆维护
- 若后续发布流程、zip 命名、tag 规范或仓库信息发生变化，同步更新本文件。
