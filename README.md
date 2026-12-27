# Oh My Aria2

基于 **[CPUI](https://cpui.io/)** 编写的 Windows aria2 下载器桌面 GUI，自动启动并托管本机 `aria2c.exe` 子进程。

## 界面预览

![Oh My Aria2 主界面（深色主题）](assets/snap/p1.png)

## 功能

- 无边框窗口与自绘标题栏：支持拖动、双击最大化/还原、右键系统菜单、最小化、最大化（含 Windows 11 贴靠布局）与边缘缩放。
- 无感秒关：点击关闭立即隐藏窗口，后台保存会话并优雅关闭 `aria2c.exe` 后自动退出进程（实测约 2.5 秒完全退出，无残留子进程）。
- 现代侧边栏布局（参考 Motrix / AriaNg）：左侧品牌区、主操作按钮、带图标与任务计数的分类导航、底部“配置设置”入口与主题切换；右侧大标题、搜索框、任务卡片与底部全局速度状态栏（含 RPC 地址一键复制）。
- 自动启动/托管 `aria2c.exe`（隐藏控制台窗口、默认固定 RPC 端口 `6800` 与持久化密钥、异常退出自动重启、外部工具可通过 JSON-RPC 推送任务）。
- 新建下载：支持 HTTP/HTTPS、FTP、磁力链接，支持多行或空格分隔批量添加、自定义保存目录、文件名和连接数。
- 任务管理：侧边分类（全部 / 下载中 / 等待·暂停 / 已完成 / 错误）+ 文件名/链接/目录搜索，暂停、继续、重试、移除、打开所在目录；任务卡片按扩展名显示类型图标。
- 移除任务可选“同时删除已下载文件”（仅单文件任务执行删除，多文件任务为避免误删只移除记录）。
- 全局控制与统计：全部暂停、全部继续、实时全局上下行速度、单任务进度条/速度/剩余时间（进度未知时固定显示 0% 空条，不播放跑马灯动画）。

## 完整配置设置页（aria2.conf）

点击左侧栏底部 **“配置设置”** 即可在右侧整页切换配置（替代旧弹窗设置），界面按标签分为 5 页：

1. **文件与会话**：默认下载目录 `dir`、磁盘空间预留 `file-allocation`、断点续传 `continue`、会话文件路径（只读，固定 `data/session.txt`）、自动保存会话间隔 `save-session-interval`。
2. **速度与缓存**：同时下载数 `max-concurrent-downloads`、单服务器连接数 `max-connection-per-server`、分段数 `split`、最小分段大小 `min-split-size`、全局下载/上传限速、磁盘缓存 `disk-cache`。
3. **远程控制 RPC**：启用 RPC（GUI 依赖，锁定开启）、RPC 端口 `rpc-listen-port`、RPC 密钥 `rpc-secret`（随机生成/复制）、外部地址展示与复制、跨域 `rpc-allow-origin-all`、局域网监听 `rpc-listen-all`（默认关闭，仅监听 `127.0.0.1`）。
4. **BitTorrent**：DHT、节点交换 PEX、本地节点发现 LPD、做种分享率 `seed-ratio`、Tracker 列表（每行一个，自动去重并转为逗号分隔的 `bt-tracker`）。
5. **aria2.conf 预览**：实时预览保存后将写入 `data/aria2.conf` 的完整文本。

配置规则：
- 首次启动若发现模板 `aria2.conf`（依次查找 exe 同级、上级、上上级及当前目录，项目根目录那份原文件保持不动），会自动导入其中的 `dir`、`file-allocation`、`split`、RPC 密钥、限速、BT/Tracker 等参数；其中 `${HOME}/Downloads` 会展开为真实主目录（如 `C:\Users\<用户名>\Downloads`）。
- 会话文件**始终固定为 exe 同级 `data/session.txt`**（不采用模板里的 `~/.aria2/...`）；程序每次启动前自动创建空会话文件，避免 aria2 因找不到 `input-file` 拒绝启动。
- 程序以 `data/config.json` 作为统一配置源，自动生成 `data/aria2.conf` 并通过 `--conf-path` 传给 `aria2c`，同时显式传入会话/RPC/端口关键参数保证一致。
- 修改后点 **“保存并应用”**：自动校验并写入 `config.json` + `data/aria2.conf`，随后自动重启内核使全部参数生效（仅切换主题不重启内核）。顶部 **“导入 aria2.conf…”** 可把外部配置文件导入表单预览，确认后再保存生效。

## 外部推送 / 第三方工具连接（RPC）

- **JSON-RPC 地址**：默认 `http://127.0.0.1:6800/jsonrpc`（只监听本机回环，不对局域网开放）。
- **RPC 密钥（token）**：首次启动写入 `data/config.json` 的 `rpc_secret`（若导入模板 `aria2.conf`，则用其中的 `rpc-secret`；没有模板则随机生成），之后重启保持不变。可在左侧栏“配置设置 → 远程控制 RPC”中查看、复制或重新生成。
- **密钥怎么填**：在第三方工具（Motrix Next、AriaNg、浏览器插件等）设置页填写 RPC 地址 `http://127.0.0.1:6800/jsonrpc` 和上面的**密钥（token / RPC Secret）**即可；工具会自动在 `params` 首位传 `"token:<密钥>"`。
- **浏览器插件 / 网页推送**：“远程控制 RPC”页中“允许跨域调用”（`rpc-allow-origin-all`）默认开启；如果只在本机软件内推送，可关掉它。
- **改了端口或密钥**：点“保存并应用”后程序会自动重启 `aria2c` 生效；若提示“RPC 端口已被占用”，换一个端口或关闭占用程序后再保存即可。密钥可在 `data/config.json` 中查看和备份。
- 直接手动调用示例（把 `<你的密钥>` 换成 `rpc_secret` 的值）：

```powershell
$body = @{ jsonrpc = '2.0'; id = '1'; method = 'aria2.getVersion'; params = @('token:<你的密钥>') } | ConvertTo-Json -Compress
Invoke-RestMethod -Uri 'http://127.0.0.1:6800/jsonrpc' -Method Post -Body $body -ContentType 'application/json'
```

## 目录与数据位置

最终发布目录只需两个文件即可运行（若同级/上级没有模板 `aria2.conf` 也能正常运行）：

```text
任意目录/
├── oh-my-aria2.exe
├── aria2c.exe
├── aria2.conf               # 可选：首次启动导入的模板（原文件不改动）
└── data/                    # 首次启动自动创建
    ├── config.json          # GUI 统一配置源（含持久化 rpc_secret）
    ├── aria2.conf           # 由配置页自动生成并传给 --conf-path
    ├── session.txt          # 会话文件（自动创建空文件，重启恢复任务）
    ├── aria2.log            # aria2 警告/错误日志
    └── downloads/           # 默认下载目录（若未从模板导入 dir）
```

> 所有数据文件都放在**当前运行的 `oh-my-aria2.exe` 所在目录的 `data` 子目录**下，不写 `%APPDATA%`。若 `data` 目录无写入权限，界面会明确提示。

## 编译与运行

要求 Rust ≥ 1.89（已使用 Rust 1.100 验证）和 Windows MSVC 工具链。

```powershell
# 运行测试
cargo test

# Debug 运行（开发时也会自动找到项目根目录的 aria2c.exe）
cargo run

# 构建 Release 版本
cargo build --release

# 将 aria2c.exe 复制到 exe 旁边，便于直接双击或打包分发
Copy-Item .\aria2c.exe .\target\release\aria2c.exe -Force
```

Release 程序位于 `target/release/oh-my-aria2.exe`（上面命令已把 `aria2c.exe` 一并放到同级目录，整目录可直接拷贝分发）。

## 给测试人员的 GUI 验收步骤

1. **首次启动与侧栏布局**
   - 双击 `target/release/oh-my-aria2.exe`（确认同级已有 `aria2c.exe`）。
   - 预期：无边框窗口，左侧品牌区、“新建下载”主按钮与 5 个任务分类项，底部“配置设置”；右侧大标题、搜索框、工具栏；底部状态栏显示状态、上下行速度与 `http://127.0.0.1:6800/jsonrpc`。exe 同级生成 `data` 文件夹（含 `config.json`、自动生成的 `aria2.conf`、自动创建的 `session.txt`）。
2. **侧栏切换配置整页**
   - 点击左侧栏 **“配置设置”** → 右侧切换为整页设置（标题“配置设置”），依次点击顶部 5 个标签（文件与会话 / 速度与缓存 / 远程控制 RPC / BitTorrent / aria2.conf 预览）均能正常滚动与显示，再点击任一任务分类返回任务列表。
3. **配置保存与内核生效**
   - 在“速度与缓存”修改最大同时下载数或分段数，或在“BitTorrent”增删一行 Tracker，点击 **“保存并应用”** → 提示保存并重启内核成功，列表刷新为“内核运行中”。
   - 用文本编辑器打开 `data/aria2.conf` 确认对应字段已写入，且 `session.txt` 仍在 `data/session.txt`；项目根目录的原始 `aria2.conf` 未被改动。
   - 测试 **“导入 aria2.conf…”** 选择项目根目录的 `aria2.conf` → 各输入框更新为文件中的值（会话路径仍保持 `data/session.txt` 只读），未保存时切页有未保存提示或放弃更改可恢复。
4. **添加单个 HTTP 下载与进度刷新**
   - 点击“新建下载”，输入一个可公开访问的 HTTP 测试链接（例如本地 HTTP 服务文件），点击“开始下载”。
   - 预期：任务出现在“全部”和“下载中”，任务名显示文件名，进度条按百分比绘制（未拿到大小时显示 0% 空进度条，无跑马灯），速度/剩余时间每秒刷新。
   - 在顶部搜索框输入文件名一部分 → 列表实时过滤。
5. **暂停、继续、目录、筛选**
   - 点击任务行的暂停/继续纯图标按钮、文件夹按钮、删除按钮，以及顶部“全部暂停 / 全部继续” → 状态与左侧分类计数同步变化。
6. **表单校验与移除保护**
   - 新建下载输入 `abc` 点击开始下载 → 红色错误提示且不添加任务。
   - 对已完成单文件任务点删除并勾选“同时删除文件” → 文件被删；多文件任务只移除记录并提示保护。
7. **主题与整体视觉**
   - 点击左侧栏底部“外观主题”右侧的太阳/月亮图标 → 浅/深色主题切换且不重启内核；任务页与配置页在两种主题下文字与边框对比清晰、无错位溢出。
8. **无边框标题栏与秒关验收**
   - 标题栏拖动、双击最大化/还原、最小化、最大化按钮悬停贴靠布局、边缘缩放正常。
   - 保留一个未完成下载，点击右上角关闭（或 Alt+F4）→ 窗口立即消失无“未响应”，几秒内主程序与 `aria2c.exe` 子进程全部退出；再次启动会话任务恢复。
9. **外部 RPC 固定端口与密钥持久化**
   - 在“配置设置 → 远程控制 RPC”确认默认端口 `6800`、密钥非空、跨域开启；点“复制地址”“复制密钥”确认剪贴板正确。
   - 将 `http://127.0.0.1:6800/jsonrpc` 和密钥填入外部推送工具点击“测试连接” → 连接成功且不报 `Unauthorized`；外部推送一个测试链接 → 出现在下载列表。
   - 完全关闭程序后重新打开 → 底部状态栏 RPC 地址不变，`data/config.json` 中 `rpc_secret` 不变，外部工具无需重配仍可直接推送。

如某一步不符合预期，请把界面现象、`data/aria2.log` 内容以及操作步骤反馈给开发者。
