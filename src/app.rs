mod settings_page;

use crate::config::{find_template_conf, rpc_url, AppConfig, AppPaths};
use crate::process::open_in_file_manager;
use crate::state::{format_bytes, format_eta, format_speed, parse_url_lines, Filter, Task};
use crate::update::{
    app_icon_bitmap, fetch_latest_github_release, github_owner_repo, open_external_url, UpdateOutcome,
};
use crate::worker::{
    spawn_worker, EngineState, ToastKind, WorkerCommand, WorkerEvent,
};
use cpui::{
    App, AppControl, Appearance, Bitmap, FileDialog, IconName, Locale, Options, Style, Ui, Waker, Window,
};
use cpui_desktop::{SingleInstance, Tray, TrayEvent, TrayItem, TrayMenu};

/// 单实例与托盘共用的应用标识：按当前用户区分实例。
pub const APP_INSTANCE_ID: &str = "com.nibutcrazy.oh-my-aria2";
use settings_page::SettingsDraft;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// 仓库地址：读取 Cargo.toml 的 repository 字段。
/// “关于”里的「仓库」「反馈」「检查更新」均从这里取地址；反馈默认用 <仓库>/issues。
pub const REPOSITORY_URL: &str = env!("CARGO_PKG_REPOSITORY");
/// 可选：单独指定反馈地址（留空则默认使用 <REPOSITORY_URL>/issues）。
pub const FEEDBACK_URL: &str = "";

fn feedback_url() -> String {
    if !FEEDBACK_URL.trim().is_empty() {
        return FEEDBACK_URL.trim().to_string();
    }
    let repo = REPOSITORY_URL.trim().trim_end_matches('/');
    if repo.is_empty() {
        String::new()
    } else {
        format!("{repo}/issues")
    }
}

pub fn window_options(theme: u8) -> Options {
    let opts = Options::new("Oh My Aria2")
        .size(1220, 780)
        .min_size(980, 620)
        .centered()
        .decorations(false)
        .locale(Locale::zh_cn())
        .appearance(appearance_from_code(theme));
    if let Some(icon) = app_icon_bitmap(256) {
        opts.icon(icon)
    } else {
        opts
    }
}

/// 防止 Windows 在窗口首次显示及随后的无边框尺寸调整时，用窗口类默认背景刷（白色）
/// 执行 `WM_ERASEBKGND` 把已绘制的深色画面擦白。
/// 把窗口类的背景刷替换为与主题底色一致的深色实心刷，并在窗口尚未显示的首帧 `ui()` 里完成。
#[cfg(windows)]
fn prevent_white_background_erase(dark: bool) {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(
            lp_enum_func: Option<unsafe extern "system" fn(*mut c_void, isize) -> i32>,
            l_param: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        fn GetWindowTextLengthW(hwnd: *mut c_void) -> i32;
        fn GetWindowTextW(hwnd: *mut c_void, lp_string: *mut u16, n_max_count: i32) -> i32;
        fn SetClassLongPtrW(hwnd: *mut c_void, n_index: i32, dw_new_long: isize) -> isize;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateSolidBrush(color: u32) -> *mut c_void;
    }

    unsafe extern "system" fn find_main(hwnd: *mut c_void, lparam: isize) -> i32 {
        unsafe {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != std::process::id() {
                return 1;
            }
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 || len > 64 {
                return 1;
            }
            let mut buf = [0u16; 64];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), 64);
            let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
            if title != "Oh My Aria2" {
                return 1;
            }
            *(lparam as *mut *mut c_void) = hwnd;
            0 // 找到即停止枚举
        }
    }

    // 每个实例进程只设置一次；brush 句柄随进程生命周期保留（只创建一次）。
    static BRUSH_DARK: AtomicIsize = AtomicIsize::new(0);
    static BRUSH_LIGHT: AtomicIsize = AtomicIsize::new(0);
    static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
    static LAST_BRUSH: AtomicIsize = AtomicIsize::new(0);
    const GCLP_HBRBACKGROUND: i32 = -10;

    unsafe {
        let cached_hwnd = MAIN_HWND.load(Ordering::Relaxed);
        let hwnd = if cached_hwnd != 0 {
            cached_hwnd as *mut c_void
        } else {
            let mut found: *mut c_void = std::ptr::null_mut();
            EnumWindows(Some(find_main), (&raw mut found) as isize);
            if found.is_null() {
                return;
            }
            MAIN_HWND.store(found as isize, Ordering::Relaxed);
            found
        };
        let slot = if dark { &BRUSH_DARK } else { &BRUSH_LIGHT };
        let mut brush = slot.load(Ordering::Relaxed);
        if brush == 0 {
            // COLORREF 为 0x00BBGGRR：与 CPUI 默认深色底色 #18181b、浅色 #ffffff 对齐
            let color = if dark { 0x001b_1818 } else { 0x00ff_ffff };
            let b = CreateSolidBrush(color);
            brush = b as isize;
            slot.store(brush, Ordering::Relaxed);
        }
        if LAST_BRUSH.load(Ordering::Relaxed) != brush {
            SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, brush);
            LAST_BRUSH.store(brush, Ordering::Relaxed);
        }
    }
}

pub fn close_should_finish(worker_done: bool, elapsed: Duration) -> bool {
    worker_done || elapsed >= Duration::from_secs(9)
}

fn appearance_from_code(code: u8) -> Appearance {
    match code {
        1 => Appearance::Light,
        2 => Appearance::Dark,
        _ => Appearance::System,
    }
}

pub fn validate_new_task(urls_text: &str, dir: &str) -> Result<Vec<String>, String> {
    if dir.trim().is_empty() {
        return Err("请填写保存目录。".to_string());
    }
    let (valid, invalid) = parse_url_lines(urls_text);
    if valid.is_empty() {
        return Err("请至少输入一个有效链接（支持 http://、https://、ftp://、magnet:?）。".to_string());
    }
    if !invalid.is_empty() {
        let first: String = invalid[0].chars().take(60).collect();
        return Err(format!(
            "包含无法识别的内容（共 {} 项），例如：{first}",
            invalid.len()
        ));
    }
    Ok(valid)
}

pub fn task_matches_search(task: &Task, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    if task.name().to_lowercase().contains(&q) || task.dir.to_lowercase().contains(&q) {
        return true;
    }
    task.source_uris().iter().any(|u| u.to_lowercase().contains(&q))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MainPage {
    Tasks,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavSelection {
    All,
    Active,
    Waiting,
    Complete,
    Error,
    Settings,
}

impl NavSelection {
    fn from_page(page: MainPage, filter: Filter) -> Self {
        if page == MainPage::Settings {
            return Self::Settings;
        }
        match filter {
            Filter::All => Self::All,
            Filter::Active => Self::Active,
            Filter::Waiting => Self::Waiting,
            Filter::Complete => Self::Complete,
            Filter::Error => Self::Error,
        }
    }

    fn apply(self, page: &mut MainPage, filter: &mut Filter) {
        match self {
            Self::Settings => *page = MainPage::Settings,
            other => {
                *page = MainPage::Tasks;
                *filter = match other {
                    Self::All => Filter::All,
                    Self::Active => Filter::Active,
                    Self::Waiting => Filter::Waiting,
                    Self::Complete => Filter::Complete,
                    Self::Error => Filter::Error,
                    Self::Settings => unreachable!(),
                };
            }
        }
    }
}

struct UiToast {
    title: String,
    detail: Option<String>,
    kind: ToastKind,
}

enum TaskAction {
    Pause(String),
    Unpause(String),
    Retry(String),
    OpenDir(String),
    AskRemove { gid: String, name: String },
}

pub struct DownloaderApp {
    paths: Option<AppPaths>,
    startup_error: Option<String>,
    config: AppConfig,
    cmd_tx: Option<Sender<WorkerCommand>>,
    evt_rx: Receiver<WorkerEvent>,
    evt_tx_keep: Option<Sender<WorkerEvent>>,
    shutdown_flag: Arc<AtomicBool>,
    close_flag: bool,
    close_rx: Option<Receiver<()>>,
    close_started_at: Option<Instant>,
    close_window_hidden: bool,
    waker: Option<Waker>,
    appearance_applied: bool,

    engine_state: EngineState,
    rpc_port: Option<u16>,
    download_bps: u64,
    upload_bps: u64,
    tasks: Vec<Task>,
    filter: Filter,
    page: MainPage,
    search_query: String,
    notices: VecDeque<UiToast>,
    dismissible_notice: Option<String>,

    // “关于”弹窗：logo 位图与异步检查更新状态
    about_logo: Option<Bitmap>,
    update_rx: Option<Receiver<Result<UpdateOutcome, String>>>,
    update_status: String,
    update_latest_url: Option<String>,

    // 单实例（cpui-desktop）：必须全程持有；二次启动通过它唤起并聚焦本窗口
    single_instance: Option<SingleInstance>,
    // 系统托盘（cpui-desktop）：必须在 App::update 里创建并持有，Drop 时自动移除图标
    tray: Option<Tray>,
    tray_init_tried: bool,
    tray_hide_pending: bool,

    // 新建下载表单（会话内记住上次输入，不悄悄覆盖设置页的全局 dir）
    new_urls: String,
    new_dir: String,
    new_out: String,
    new_split: u32,
    new_tried: bool,

    // 整页配置表单
    settings_draft: SettingsDraft,
    settings_tab: usize,
    settings_error: Option<String>,
    /// 是否正在弹出「恢复默认配置」确认对话框。
    confirm_restore_default: bool,

    // 删除确认
    pending_remove: Option<(String, String)>,
    remove_delete_file: bool,
}

impl DownloaderApp {
    pub fn new(single_instance: Option<SingleInstance>, instance_error: Option<String>) -> Self {
        let (evt_tx, evt_rx) = channel();
        let default_cfg = AppConfig::default();
        let mut app = Self {
            paths: None,
            startup_error: None,
            config: default_cfg.clone(),
            cmd_tx: None,
            evt_rx,
            evt_tx_keep: Some(evt_tx),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            close_flag: false,
            close_rx: None,
            close_started_at: None,
            close_window_hidden: false,
            waker: None,
            appearance_applied: false,
            engine_state: EngineState::Starting,
            rpc_port: None,
            download_bps: 0,
            upload_bps: 0,
            tasks: Vec::new(),
            filter: Filter::All,
            page: MainPage::Tasks,
            search_query: String::new(),
            notices: VecDeque::new(),
            dismissible_notice: None,
            about_logo: app_icon_bitmap(128),
            update_rx: None,
            update_status: String::new(),
            update_latest_url: None,
            single_instance,
            tray: None,
            tray_init_tried: false,
            tray_hide_pending: false,
            new_urls: String::new(),
            new_dir: default_cfg.download_dir.clone(),
            new_out: String::new(),
            new_split: default_cfg.default_split,
            new_tried: false,
            settings_draft: SettingsDraft::from_config(&default_cfg),
            settings_tab: 0,
            settings_error: None,
            confirm_restore_default: false,
            pending_remove: None,
            remove_delete_file: false,
        };
        if let Some(msg) = instance_error {
            app.push_toast("单实例保护未生效", Some(msg), ToastKind::Warning);
        }
        app.initialize_paths();
        app
    }

    fn initialize_paths(&mut self) {
        match AppPaths::from_current_exe() {
            Ok(paths) => {
                if let Err(e) = paths.ensure_writable() {
                    self.startup_error = Some(e);
                    self.paths = Some(paths);
                    self.engine_state = EngineState::Stopped;
                    return;
                }
                let (mut cfg, mut warn) = paths.load_config();
                if !cfg.aria2_conf_imported {
                    if let Some(template) = find_template_conf(&paths.exe_dir) {
                        match crate::aria2_conf::import_from_file(&mut cfg, &template) {
                            Ok(warnings) => {
                                cfg.aria2_conf_imported = true;
                                let mut note = format!(
                                    "已按模板 {} 导入初始参数（含下载目录与 RPC 密钥；会话固定保存在 data/session.txt）。",
                                    template.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "aria2.conf".to_string())
                                );
                                if !warnings.is_empty() {
                                    note.push_str(&format!(" 注意：{}", warnings.join("；")));
                                }
                                warn = Some(match warn {
                                    Some(w) => format!("{w}\n{note}"),
                                    None => note,
                                });
                            }
                            Err(e) => {
                                warn = Some(format!("导入模板 aria2.conf 失败：{e}"));
                            }
                        }
                    } else {
                        cfg.aria2_conf_imported = true;
                    }
                    cfg.sanitize();
                    let _ = paths.save_config(&cfg);
                }
                if let Err(e) = paths.write_aria2_conf(&cfg) {
                    warn = Some(match warn {
                        Some(w) => format!("{w}\n{e}"),
                        None => e,
                    });
                }
                self.new_dir = cfg.download_dir.clone();
                self.new_split = cfg.default_split;
                self.settings_draft = SettingsDraft::from_config(&cfg);
                self.config = cfg;
                self.dismissible_notice = warn;
                self.paths = Some(paths);
                self.startup_error = None;
            }
            Err(e) => {
                self.startup_error = Some(e);
                self.engine_state = EngineState::Stopped;
            }
        }
    }

    fn ensure_worker_started(&mut self, waker: Waker) {
        if self.close_flag
            || self.close_started_at.is_some()
            || self.cmd_tx.is_some()
            || self.startup_error.is_some()
        {
            return;
        }
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let (cmd_tx, cmd_rx) = channel();
        let (evt_tx, evt_rx) = channel();
        self.evt_rx = evt_rx;
        self.evt_tx_keep = Some(evt_tx.clone());
        self.engine_state = EngineState::Starting;
        spawn_worker(
            self.config.clone(),
            paths,
            cmd_rx,
            evt_tx,
            waker,
            self.shutdown_flag.clone(),
        );
        self.cmd_tx = Some(cmd_tx);
    }

    fn send_cmd(&self, cmd: WorkerCommand) -> bool {
        match self.cmd_tx.as_ref() {
            Some(tx) => tx.send(cmd).is_ok(),
            None => false,
        }
    }

    fn push_toast(&mut self, title: impl Into<String>, detail: Option<String>, kind: ToastKind) {
        self.notices.push_back(UiToast {
            title: title.into(),
            detail,
            kind,
        });
    }

    fn drain_worker_events(&mut self) {
        while let Ok(ev) = self.evt_rx.try_recv() {
            match ev {
                WorkerEvent::Status { state, port } => {
                    self.engine_state = state;
                    if port.is_some() {
                        self.rpc_port = port;
                    }
                }
                WorkerEvent::Snapshot {
                    download_bps,
                    upload_bps,
                    tasks,
                } => {
                    self.download_bps = download_bps;
                    self.upload_bps = upload_bps;
                    self.tasks = tasks;
                }
                WorkerEvent::Toast {
                    title,
                    detail,
                    kind,
                } => self.push_toast(title, detail, kind),
            }
        }
    }

    fn start_async_close(&mut self, waker: Waker) {
        if self.close_started_at.is_some() {
            return;
        }
        // 立即移除系统托盘图标：点击“退出”后用户马上能看到反馈，
        // aria2c 的优雅停机（保存会话等）放到后台慢慢完成，退出时再 quit 事件循环。
        self.tray = None;
        self.close_started_at = Some(Instant::now());
        self.shutdown_flag.store(true, Ordering::Relaxed);
        let (reply_tx, reply_rx) = channel();
        let sent = match self.cmd_tx.take() {
            Some(tx) => tx.send(WorkerCommand::Shutdown { reply: reply_tx }).is_ok(),
            None => false,
        };
        if sent {
            self.close_rx = Some(reply_rx);
            thread::spawn(move || {
                for _ in 0..100 {
                    thread::sleep(Duration::from_millis(100));
                    waker.wake();
                }
            });
        } else {
            self.close_rx = None;
        }
    }

    /// 仅当用户开启“关闭到托盘”、系统托盘图标可用、且当前不在退出流程中时，点关闭才隐藏窗口。
    fn should_hide_to_tray(&self) -> bool {
        self.config.close_to_tray && self.tray.is_some() && !self.close_flag
    }

    fn handle_desktop_events(&mut self, app: &mut AppControl<'_>) {
        // 单实例：二次启动被转发过来时，恢复并聚焦已有窗口（含收在托盘里隐藏的窗口）。
        if let Some(instance) = &self.single_instance {
            instance.wake_with(app.waker());
            let tokens: Vec<Option<String>> = instance
                .activations()
                .map(|activation| activation.activation_token().map(str::to_owned))
                .collect();
            if !tokens.is_empty() && !self.close_flag {
                app.show_window(Window::MAIN);
                for token in tokens {
                    app.focus_window_with_token(Window::MAIN, token.as_deref());
                }
                self.tray_hide_pending = false;
            }
        }

        // 托盘：按官方桌面集成指南在 App::update（主线程、事件循环运行中）创建并持有。
        if !self.tray_init_tried {
            self.tray_init_tried = true;
            if let Some(icon) = app_icon_bitmap(32) {
                match Tray::new(APP_INSTANCE_ID, &icon) {
                    Ok(tray) => {
                        tray.wake_with(app.waker());
                        tray.set_tooltip("Oh My Aria2");
                        tray.set_menu(
                            &TrayMenu::new()
                                .item(TrayItem::new("open", "显示主窗口"))
                                .separator()
                                .item(TrayItem::new("quit", "退出程序")),
                        );
                        self.tray = Some(tray);
                    }
                    Err(err) => {
                        self.push_toast(
                            "系统托盘图标创建失败",
                            Some(format!("{err}。若开启“关闭到托盘”，将自动回退为正常退出。")),
                            ToastKind::Warning,
                        );
                    }
                }
            }
        }
        if let Some(tray) = &self.tray {
            tray.wake_with(app.waker());
        }
        let events: Vec<TrayEvent> = self
            .tray
            .as_ref()
            .map(|tray| tray.events().collect())
            .unwrap_or_default();
        for event in events {
            match event {
                TrayEvent::Clicked => {
                    if !self.close_flag {
                        app.show_window(Window::MAIN);
                        app.focus_window(Window::MAIN);
                    }
                }
                TrayEvent::Menu(id) if id == "open" => {
                    if !self.close_flag {
                        app.show_window(Window::MAIN);
                        app.focus_window(Window::MAIN);
                    }
                }
                TrayEvent::Menu(id) if id == "quit" => {
                    // 托盘“退出程序”是真正退出：走既有的优雅停机流程（停掉 aria2c 并落盘会话）。
                    self.tray_hide_pending = false;
                    self.close_flag = true;
                    if self.close_started_at.is_none() {
                        self.start_async_close(app.waker());
                    }
                }
                _ => {}
            }
        }

        if self.tray_hide_pending {
            app.hide_window(Window::MAIN);
            self.tray_hide_pending = false;
        }
    }

    /// 悬浮在窗口右上角的窗口控制按钮组：绝对定位不占布局空间，避免撑大页面右上边距。
    fn render_window_controls(&mut self, ui: &mut Ui<'_>) {
        let maximized = ui.window_maximized();
        let mut btn_theme = ui.theme();
        btn_theme.control_height = 28.0;
        ui.row()
            .style(Style::row().size(96, 28).absolute().top(8.0).right(8.0).gap(2).items_center().justify_end())
            .drag_window()
            .children(|ui| {
                ui.with_theme(btn_theme, |ui| {
                    if ui
                        .button("最小化")
                        .icon(IconName::Minus)
                        .ghost()
                        .icon_only()
                        .w(30)
                        .tab_stop(false)
                        .tooltip("最小化")
                        .clicked()
                    {
                        ui.minimize_window();
                    }
                    if ui
                        .button(if maximized { "还原窗口" } else { "最大化" })
                        .icon(if maximized { IconName::WindowRestore } else { IconName::WindowMaximize })
                        .ghost()
                        .icon_only()
                        .w(30)
                        .tab_stop(false)
                        .tooltip(if maximized { "还原窗口" } else { "最大化" })
                        .maximize_button()
                        .clicked()
                    {
                        ui.set_window_maximized(!maximized);
                    }
                    if ui
                        .button("关闭")
                        .icon(IconName::Close)
                        .ghost()
                        .icon_only()
                        .w(30)
                        .tab_stop(false)
                        .tooltip(if self.should_hide_to_tray() { "关闭到系统托盘" } else { "关闭" })
                        .clicked()
                    {
                        if self.should_hide_to_tray() {
                            ui.hide_window();
                        } else {
                            self.close_flag = true;
                            ui.hide_window();
                        }
                    }
                });
            });
    }

    fn render_main(&mut self, ui: &mut Ui<'_>) {
        let running = matches!(self.engine_state, EngineState::Running);
        let all_count = self.tasks.iter().filter(|t| Filter::All.matches(t)).count();
        let active_count = self.tasks.iter().filter(|t| Filter::Active.matches(t)).count();
        let waiting_count = self.tasks.iter().filter(|t| Filter::Waiting.matches(t)).count();
        let complete_count = self.tasks.iter().filter(|t| Filter::Complete.matches(t)).count();
        let error_count = self.tasks.iter().filter(|t| Filter::Error.matches(t)).count();

        ui.row().w_fill().h_fill().gap(0).children(|ui| {
            // ── 左侧通顶导航栏 ──
            // 用 bg_muted 与右侧默认背景区分整块底色，并从窗口最顶端铺到底部。
            // drag_window 会自动排除内部按钮子组件，空白处可拖动、双击最大化、右键系统菜单。
            // 四边统一 12px 外边距（上=下=左=右）
            ui.column().w(212).h_fill().px(12).pt(14).pb(6).gap(4).bg_muted().drag_window().children(|ui| {
                if ui.button("新建下载").icon(IconName::Plus).primary().w_fill().clicked() {
                    if self.new_dir.trim().is_empty() {
                        self.new_dir = self.config.download_dir.clone();
                    }
                    self.new_tried = false;
                    ui.open_dialog("new_task");
                }

                ui.sidebar_label("任务列表");
                let current_nav = NavSelection::from_page(self.page, self.filter);
                let mut nav = current_nav;
                // 局部主题：行高调为 32（与 Medium 按钮等高）；选中底色改用 secondary，避免和侧栏 bg_muted 撞色。
                let mut nav_theme = ui.theme();
                nav_theme.row_height = 32.0;
                nav_theme.muted = nav_theme.secondary;
                ui.with_theme(nav_theme, |ui| {
                    ui.sidebar_item(&mut nav, NavSelection::All, "全部任务").icon(IconName::Layers).badge(all_count.to_string());
                    ui.sidebar_item(&mut nav, NavSelection::Active, "下载中").icon(IconName::ArrowDown).badge(active_count.to_string());
                    ui.sidebar_item(&mut nav, NavSelection::Waiting, "等待 / 暂停").icon(IconName::Pause).badge(waiting_count.to_string());
                    ui.sidebar_item(&mut nav, NavSelection::Complete, "已完成").icon(IconName::Check).badge(complete_count.to_string());
                    ui.sidebar_item(&mut nav, NavSelection::Error, "错误").icon(IconName::Alert).badge(error_count.to_string());

                    ui.spacer();

                    ui.sidebar_label("系统");
                    ui.sidebar_item(&mut nav, NavSelection::Settings, "配置设置").icon(IconName::Settings);
                });

                if nav != current_nav {
                    nav.apply(&mut self.page, &mut self.filter);
                    if nav == NavSelection::Settings {
                        self.load_settings_draft();
                    }
                }

                // 主题快速切换行：位于底部 12px 内边距之上，与左/上边距相等。
                let is_dark_now = ui.theme().is_dark();
                let mut foot_theme = ui.theme();
                foot_theme.control_height = 28.0;
                ui.row().w_fill().h(28).px(4).justify_between().items_center().children(|ui| {
                    ui.text("外观主题").text_sm().muted();
                    let icon = if is_dark_now { IconName::Sun } else { IconName::Moon };
                    let tip = if is_dark_now {
                        "当前为深色主题，点击切换浅色"
                    } else {
                        "当前为浅色主题，点击切换深色"
                    };
                    ui.with_theme(foot_theme, |ui| {
                        if ui.button("切换深浅色").icon(icon).ghost().icon_only().w(30).tooltip(tip).clicked() {
                            let next = if is_dark_now { 1 } else { 2 };
                            let mut cfg = self.config.clone();
                            cfg.theme = next;
                            if let Some(p) = &self.paths {
                                let _ = p.save_config(&cfg);
                            }
                            self.config = cfg;
                            self.settings_draft.cfg.theme = next;
                            ui.set_appearance(appearance_from_code(next));
                        }
                    });
                });
            });

            // ── 右侧内容区 ──
            ui.column().w_fill().h_fill().gap(0).children(|ui| {
                if self.page == MainPage::Settings {
                    self.render_settings_page(ui);
                } else {
                    self.render_tasks_page(ui, running);
                }
                self.render_status_bar(ui);
            });
        });

        self.render_new_task_dialog(ui);
        self.render_remove_dialog(ui);
        self.render_restore_confirm_dialog(ui);
        self.render_about_dialog(ui);
    }

    fn render_tasks_page(&mut self, ui: &mut Ui<'_>, running: bool) {
        let page_title = match self.filter {
            Filter::All => "全部任务",
            Filter::Active => "下载中",
            Filter::Waiting => "等待与暂停",
            Filter::Complete => "已完成",
            Filter::Error => "错误",
        };

        let filtered: Vec<Task> = self
            .tasks
            .iter()
            .filter(|t| self.filter.matches(t) && task_matches_search(t, &self.search_query))
            .cloned()
            .collect();
        let visible_count = filtered.len();
        let active_count = self.tasks.iter().filter(|t| t.status == "active").count();
        let resumable_count = self.tasks.iter().filter(|t| matches!(t.status.as_str(), "paused" | "waiting")).count();

        ui.column().w_fill().h_fill().p(20).pb(0).gap(12).children(|ui| {
            // 页面标题行：左侧标题与计数，右侧快捷图标组与下方搜索框右边缘对齐（pt(20) 避开右上角窗口按钮）。
            ui.row().w_fill().pt(20).items_center().justify_between().gap(12).drag_window().children(|ui| {
                ui.column().gap(2).children(|ui| {
                    ui.text(page_title).font_bold().text_size(20.0);
                    ui.text(format_args!("显示 {visible_count} 个任务 · 运行中 {}", self.tasks.iter().filter(|t| t.status == "active").count()))
                        .text_sm()
                        .muted();
                });
                ui.row().gap(6).items_center().children(|ui| {
                    // 1) RPC 密钥：点击复制当前生效的密钥
                    let secret = self.config.rpc_secret.trim().to_string();
                    if ui.button("RPC 密钥").ghost().icon(IconName::Lock).icon_only().tooltip("复制 RPC 密钥").clicked() {
                        if secret.is_empty() {
                            self.push_toast("当前未设置 RPC 密钥", None, ToastKind::Info);
                        } else {
                            ui.copy_text(secret);
                            self.push_toast("已复制 RPC 密钥", None, ToastKind::Success);
                        }
                    }
                    // 2) 目录：打开当前下载目标目录（不存在时先创建）
                    let raw_dir = self.config.download_dir.trim().to_string();
                    if ui
                        .button("下载目录")
                        .ghost()
                        .icon(IconName::FolderOpen)
                        .icon_only()
                        .tooltip(format!("打开下载目录：{raw_dir}"))
                        .clicked()
                    {
                        let mut dir_path = PathBuf::from(&raw_dir);
                        if dir_path.is_relative() {
                            if let Some(p) = &self.paths {
                                dir_path = p.exe_dir.join(dir_path);
                            }
                        }
                        if raw_dir.is_empty() {
                            self.push_toast("未设置下载目录", None, ToastKind::Info);
                        } else {
                            let _ = std::fs::create_dir_all(&dir_path);
                            if let Err(e) = open_in_file_manager(&dir_path.to_string_lossy()) {
                                self.push_toast("打开下载目录失败", Some(e), ToastKind::Error);
                            }
                        }
                    }
                    // 3) 立即保存会话（手动触发 aria2.saveSession 写入 session.txt）
                    if ui
                        .button("保存会话")
                        .ghost()
                        .icon(IconName::Save)
                        .icon_only()
                        .tooltip("立即保存会话到 session.txt")
                        .disabled(!running)
                        .clicked()
                    {
                        self.send_cmd(WorkerCommand::SaveSession);
                    }
                    // 4) 关于：软件信息、仓库、反馈与检查更新
                    if ui
                        .button("关于")
                        .ghost()
                        .icon(IconName::Info)
                        .icon_only()
                        .tooltip("关于软件")
                        .clicked()
                    {
                        ui.open_dialog("about");
                    }
                });
            });

            // 工具条：左侧全部暂停/继续；右侧固定放置搜索框（清除按钮占位固定，输入时不左右跳动）。
            ui.row().w_fill().items_center().justify_between().gap(8).children(|ui| {
                ui.row().gap(8).items_center().children(|ui| {
                    if ui.button("全部暂停").outline().icon(IconName::Pause).disabled(!running || active_count == 0).clicked() {
                        self.send_cmd(WorkerCommand::PauseAll);
                    }
                    if ui.button("全部继续").outline().icon(IconName::Play).disabled(!running || resumable_count == 0).clicked() {
                        self.send_cmd(WorkerCommand::UnpauseAll);
                    }
                });
                ui.row().gap(4).items_center().children(|ui| {
                    ui.row().w(28).items_center().justify_center().children(|ui| {
                        if !self.search_query.is_empty()
                            && ui.button("清空搜索").icon(IconName::Close).ghost().icon_only().small().tooltip("清空搜索").clicked()
                        {
                            self.search_query.clear();
                        }
                    });
                    ui.text_input(&mut self.search_query).placeholder("搜索文件名、链接或目录…").w(240);
                });
            });

            if let Some(note) = self.dismissible_notice.clone() {
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text(note).text_sm().muted().line_clamp(2).w_fill();
                    if ui.button("知道了").small().ghost().clicked() {
                        self.dismissible_notice = None;
                    }
                });
            }
            if let EngineState::Error(msg) = &self.engine_state {
                let danger = ui.theme().danger;
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.icon(IconName::Alert).size(16).text_color(danger);
                    ui.text(format!("内核异常：{msg}（会自动重试，也可点击底部状态栏的“内核异常”重启内核）"))
                        .text_sm()
                        .text_color(danger)
                        .w_fill();
                });
            }

            if let Some(fatal) = &self.startup_error {
                ui.card().w_fill().children(|ui| {
                    ui.text("无法初始化数据目录").font_semibold();
                    ui.text(fatal.clone()).text_sm().muted();
                });
            } else if filtered.is_empty() {
                ui.column().w_fill().h_fill().justify_center().items_center().children(|ui| {
                    ui.empty(if self.tasks.is_empty() { "还没有下载任务" } else if self.search_query.trim().is_empty() { "当前分类下没有任务" } else { "没有匹配搜索条件的任务" })
                        .icon(IconName::Download)
                        .description(if running {
                            "点击“新建下载”粘贴链接，支持批量 HTTP / FTP / 磁力链接，或从外部工具直接推送。"
                        } else {
                            "等待 aria2c 内核就绪后即可添加下载任务。"
                        })
                        .children(|ui| {
                            if ui.button("新建下载").primary().icon(IconName::Plus).disabled(!running).clicked() {
                                self.new_dir = self.config.download_dir.clone();
                                self.new_tried = false;
                                ui.open_dialog("new_task");
                            }
                        });
                });
            } else {
                let mut actions: Vec<TaskAction> = Vec::new();
                ui.list(filtered.len())
                    .row_height(108)
                    .fill()
                    .row_key(|i| filtered[i].gid.clone())
                    .show(|ui, row| {
                        let task = &filtered[row];
                        ui.column().w_fill().h_fill().pb(6).children(|ui| {
                            render_task_row(ui, task, &mut actions);
                        });
                    });
                for action in actions {
                    match action {
                        TaskAction::Pause(gid) => {
                            self.send_cmd(WorkerCommand::Pause(gid));
                        }
                        TaskAction::Unpause(gid) => {
                            self.send_cmd(WorkerCommand::Unpause(gid));
                        }
                        TaskAction::Retry(gid) => {
                            self.send_cmd(WorkerCommand::Retry(gid));
                        }
                        TaskAction::OpenDir(dir) => {
                            if let Err(e) = open_in_file_manager(&dir) {
                                self.push_toast("打开目录失败", Some(e), ToastKind::Error);
                            }
                        }
                        TaskAction::AskRemove { gid, name } => {
                            self.pending_remove = Some((gid, name));
                            self.remove_delete_file = false;
                            ui.open_dialog("confirm_remove");
                        }
                    }
                }
            }
        });
    }

    fn render_status_bar(&mut self, ui: &mut Ui<'_>) {
        let has_active_download = self.tasks.iter().any(|t| t.status == "active");
        let success = ui.theme().success;
        let warning = ui.theme().warning;
        let muted_fg = ui.theme().muted_foreground;
        let dot_color = match &self.engine_state {
            EngineState::Running => success,
            EngineState::Starting => warning,
            _ => muted_fg,
        };
        let state_text = match &self.engine_state {
            EngineState::Running => "内核运行中",
            EngineState::Starting => "内核启动中",
            EngineState::Stopped => "内核已停止",
            EngineState::Error(_) => "内核异常",
        };
        let port = self.rpc_port.unwrap_or(self.config.rpc_port);
        let url = rpc_url(port);

        let bar_bg = ui.theme().background;
        ui.row().w_fill().h(34).px(14).items_center().justify_between().gap(12).bg(bar_bg).children(|ui| {
            ui.row().gap(14).items_center().children(|ui| {
                // “内核运行中”状态区可点击重启内核
                let can_restart = self.cmd_tx.is_some();
                let (_, status_resp) = ui.row().h(26).px(6).gap(5).rounded_lg().items_center().children_with_response(|ui| {
                    ui.icon(IconName::Circle).size(10).text_color(dot_color);
                    ui.text(state_text).text_sm();
                });
                if can_restart {
                    ui.tooltip(&status_resp, "点击重启 aria2 内核");
                    if status_resp.clicked() {
                        self.send_cmd(WorkerCommand::Restart);
                        self.push_toast("正在重启 aria2c…", None, ToastKind::Info);
                    }
                }
                if has_active_download {
                    ui.row().gap(4).items_center().children(|ui| {
                        ui.icon(IconName::ArrowDown).size(13).text_color(success);
                        ui.text(format_speed(self.download_bps)).text_sm().font_semibold();
                    });
                    ui.row().gap(4).items_center().children(|ui| {
                        ui.icon(IconName::ArrowUp).size(13).text_color(muted_fg);
                        ui.text(format_speed(self.upload_bps)).text_sm().muted();
                    });
                }
            });
            ui.row().gap(8).items_center().children(|ui| {
                if ui.button("打开数据目录").ghost().small().icon(IconName::FolderOpen).icon_only().tooltip("打开 data 目录").clicked() {
                    if let Some(p) = &self.paths {
                        let dir = p.data_dir.to_string_lossy().into_owned();
                        if let Err(e) = open_in_file_manager(&dir) {
                            self.push_toast("打开目录失败", Some(e), ToastKind::Error);
                        }
                    }
                }
                ui.text(url.clone()).text_sm().muted();
                if ui.button("复制 RPC 地址").ghost().small().icon(IconName::Copy).icon_only().tooltip("复制 RPC 地址").clicked() {
                    ui.copy_text(url);
                }
            });
        });
    }

    fn render_about_dialog(&mut self, ui: &mut Ui<'_>) {
        // 收取后台检查更新结果
        if let Some(rx) = &self.update_rx {
            match rx.try_recv() {
                Ok(Ok(UpdateOutcome::UpToDate(v))) => {
                    self.update_busy_reset();
                    self.update_latest_url = None;
                    self.update_status = format!("当前已是最新版本（v{v}）");
                }
                Ok(Ok(UpdateOutcome::HasNew { version, url })) => {
                    self.update_busy_reset();
                    self.update_status = format!("发现新版本 {version}！可点击下方按钮前往下载。");
                    self.update_latest_url = Some(url);
                }
                Ok(Err(e)) => {
                    let repo = REPOSITORY_URL.trim().trim_end_matches('/').to_string();
                    self.update_busy_reset();
                    self.update_status = format!("在线查询失败：{e}（私有仓库或尚未公开 Release 时可直接打开发布页）");
                    if !repo.is_empty() {
                        self.update_latest_url = Some(format!("{repo}/releases"));
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.update_busy_reset();
                    self.update_status = "检查更新中断，请稍后再试".to_string();
                }
                Err(TryRecvError::Empty) => {}
            }
        }

        let repo = REPOSITORY_URL.trim().to_string();
        let fb = feedback_url();
        let author = env!("CARGO_PKG_AUTHORS");
        let version = env!("CARGO_PKG_VERSION");
        let update_busy = self.update_rx.is_some();

        ui.dialog("about").title("关于").children(|ui| {
            // Logo + 软件名 + 版本号
            ui.column().w_fill().items_center().gap(6).children(|ui| {
                if let Some(logo) = &self.about_logo {
                    ui.image(logo).size(88, 88);
                }
                ui.text("Oh My Aria2").font_bold().text_size(22.0);
                ui.text(format_args!("v{version}"))
                    .text_sm()
                    .muted();
            });

            // 信息卡：只保留作者，并附上 aria2c 与 CPUI 官方地址
            ui.card().w_fill().gap(8).p(12).children(|ui| {
                let info_row = |ui: &mut Ui<'_>, label: &str, value: &str| {
                    ui.row().w_fill().items_center().gap(10).children(|ui| {
                        ui.text(label).text_sm().muted().w(56);
                        ui.text(value).text_sm().line_clamp(1);
                    });
                };
                info_row(ui, "作者", author);
                for (label, url) in [
                    ("aria2c", "https://aria2.org/zh/"),
                    ("CPUI", "https://cpui.io/zh-cn/"),
                ] {
                    let mut open = false;
                    ui.row().w_fill().items_center().gap(10).children(|ui| {
                        ui.text(label).text_sm().muted().w(56);
                        ui.text(url).text_sm().w_fill().line_clamp(1);
                        if ui.button("打开").ghost().small().icon(IconName::Globe).clicked() {
                            open = true;
                        }
                    });
                    if open {
                        if let Err(e) = open_external_url(url) {
                            self.push_toast("打开链接失败", Some(e), ToastKind::Error);
                        }
                    }
                }
            });

            // 按钮一行：最左「检查更新」，右侧「仓库 / 反馈 / 关闭」
            ui.row().w_fill().items_center().justify_between().gap(8).pt(2).children(|ui| {
                if ui
                    .button("检查更新")
                    .primary()
                    .icon(IconName::Refresh)
                    .disabled(update_busy)
                    .clicked()
                {
                    if repo.is_empty() {
                        self.update_status = "尚未配置仓库地址，暂时无法在线检查更新（在 src/app.rs 顶部 REPOSITORY_URL 填入即可）".to_string();
                        self.update_latest_url = None;
                    } else if github_owner_repo(&repo).is_some() {
                        let (tx, rx) = channel();
                        self.update_rx = Some(rx);
                        self.update_latest_url = None;
                        self.update_status = "正在检查最新版本…".to_string();
                        let repo_for_check = repo.clone();
                        thread::spawn(move || {
                            let res = fetch_latest_github_release(&repo_for_check);
                            let _ = tx.send(res);
                        });
                        if let Some(w) = &self.waker {
                            let w = w.clone();
                            thread::spawn(move || {
                                for _ in 0..90 {
                                    thread::sleep(Duration::from_millis(100));
                                    w.wake();
                                }
                            });
                        }
                    } else {
                        // 非 GitHub 仓库：按约定自动改为打开发布页
                        let releases = format!("{}/releases", repo.trim_end_matches('/'));
                        match open_external_url(&releases) {
                            Ok(()) => self.update_status = "非 GitHub 仓库，已为你打开 Releases 发布页".to_string(),
                            Err(e) => self.update_status = format!("打开发布页失败：{e}"),
                        }
                    }
                }
                ui.row().items_center().gap(8).children(|ui| {
                    if ui.button("仓库").outline().icon(IconName::Globe).clicked() {
                        if repo.is_empty() {
                            self.push_toast(
                                "未配置仓库地址",
                                Some("在 src/app.rs 顶部 REPOSITORY_URL 填入仓库 URL 即可启用".to_string()),
                                ToastKind::Info,
                            );
                        } else if let Err(e) = open_external_url(&repo) {
                            self.push_toast("打开仓库失败", Some(e), ToastKind::Error);
                        }
                    }
                    if ui.button("反馈").outline().icon(IconName::Alert).clicked() {
                        if fb.is_empty() {
                            self.push_toast("未配置反馈地址", None, ToastKind::Info);
                        } else if let Err(e) = open_external_url(&fb) {
                            self.push_toast("打开反馈页失败", Some(e), ToastKind::Error);
                        }
                    }
                    if ui.button("关闭").outline().clicked() {
                        ui.close_dialog("about");
                    }
                });
            });

            if !self.update_status.is_empty() {
                ui.text(&self.update_status).text_sm().muted().w_fill().line_clamp(3);
            }
            if let Some(url) = self.update_latest_url.clone() {
                let label = if url.ends_with("/releases") { "打开 Releases 发布页" } else { "前往下载新版本" };
                if ui.button(label).primary().icon(IconName::Download).clicked() {
                    if let Err(e) = open_external_url(&url) {
                        self.push_toast("打开下载页失败", Some(e), ToastKind::Error);
                    }
                }
            }
        });
    }

    fn update_busy_reset(&mut self) {
        self.update_rx = None;
    }

    fn render_new_task_dialog(&mut self, ui: &mut Ui<'_>) {
        ui.dialog("new_task").title("新建下载").children(|ui| {
            ui.text("支持 HTTP/HTTPS、FTP、磁力链接；多行或空格分隔可批量添加。")
                .text_sm()
                .muted();

            ui.field("下载链接").required().children(|ui| {
                ui.text_input(&mut self.new_urls)
                    .multiline(5)
                    .placeholder("https://example.com/file.zip\nmagnet:?xt=urn:btih:...");
            });

            ui.field("保存目录").required().children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text_input(&mut self.new_dir).placeholder("下载保存目录");
                    if ui.button("浏览…").outline().clicked() {
                        let dir = PathBuf::from(self.new_dir.clone());
                        ui.show_file_dialog(
                            "new_task_dir",
                            FileDialog::open_folder().title("选择保存目录").directory(dir),
                        );
                    }
                });
            });

            ui.field("文件名（可选）")
                .description("仅添加单个非磁力链接时生效；留空自动识别")
                .children(|ui| {
                    ui.text_input(&mut self.new_out).placeholder("留空使用服务器文件名");
                });

            ui.field("单任务连接数 / 分片数").children(|ui| {
                ui.row().gap(12).items_center().children(|ui| {
                    ui.number_input(&mut self.new_split, 1u32..=16u32);
                    ui.text("建议 8～16，aria2 上限为 16").text_sm().muted();
                });
            });

            let validation_error = validate_new_task(&self.new_urls, &self.new_dir).err();
            if self.new_tried {
                if let Some(err) = &validation_error {
                    let danger_color = ui.theme().danger;
                    ui.text(err.clone()).text_sm().text_color(danger_color);
                }
            }

            ui.row().w_fill().justify_end().gap(8).pt(4).children(|ui| {
                if ui.button("取消").ghost().clicked() {
                    ui.close_dialog("new_task");
                }
                if ui.button("开始下载").primary().clicked() {
                    self.new_tried = true;
                    if let Ok(urls) = validate_new_task(&self.new_urls, &self.new_dir) {
                        let cmd = WorkerCommand::AddUris {
                            urls,
                            dir: self.new_dir.trim().to_string(),
                            out: self.new_out.trim().to_string(),
                            split: self.new_split,
                        };
                        if self.send_cmd(cmd) {
                            self.new_urls.clear();
                            self.new_out.clear();
                            self.new_tried = false;
                            ui.close_dialog("new_task");
                        } else {
                            self.push_toast("后台线程未就绪，请稍后再试", None, ToastKind::Warning);
                        }
                    }
                }
            });
        });
    }

    fn render_remove_dialog(&mut self, ui: &mut Ui<'_>) {
        let info = self.pending_remove.clone();
        if info.is_none() {
            return;
        }
        let (gid, name) = info.unwrap();
        ui.dialog("confirm_remove").title("移除下载任务？").children(|ui| {
            ui.text(format_args!("确定要移除“{name}”吗？")).line_clamp(3).w_fill();
            ui.checkbox(&mut self.remove_delete_file, "同时删除已下载的文件（仅单文件任务）");
            ui.text("多文件任务只会移除下载记录，磁盘文件会被保留。")
                .text_sm()
                .muted();
            ui.row().w_fill().justify_end().gap(8).pt(4).children(|ui| {
                if ui.button("取消").ghost().clicked() {
                    ui.close_dialog("confirm_remove");
                    self.pending_remove = None;
                }
                if ui.button("确认移除").danger().clicked() {
                    self.send_cmd(WorkerCommand::Remove {
                        gid: gid.clone(),
                        delete_file: self.remove_delete_file,
                    });
                    self.pending_remove = None;
                    ui.close_dialog("confirm_remove");
                }
            });
        });
    }

    fn handle_file_dialogs(&mut self, ui: &mut Ui<'_>) {
        if let Some(path) = ui
            .file_dialog_result("new_task_dir")
            .and_then(|p| p.first())
            .cloned()
        {
            self.new_dir = path.to_string_lossy().into_owned();
        }
        if let Some(path) = ui
            .file_dialog_result("settings_dir")
            .and_then(|p| p.first())
            .cloned()
        {
            self.settings_draft.cfg.download_dir = path.to_string_lossy().into_owned();
        }
        if let Some(path) = ui
            .file_dialog_result("settings_aria2_bin")
            .and_then(|p| p.first())
            .cloned()
        {
            self.settings_draft.cfg.aria2_path = path.to_string_lossy().into_owned();
        }
        if let Some(path) = ui
            .file_dialog_result("settings_import_conf")
            .and_then(|p| p.first())
            .cloned()
        {
            self.import_conf_into_draft(&path);
        }
    }

    fn render_startup_fatal(&mut self, ui: &mut Ui<'_>) {
        ui.column().fill().p(32).gap(12).children(|ui| {
            ui.heading("Oh My Aria2 启动失败");
            if let Some(err) = &self.startup_error {
                ui.alert(err.clone()).danger();
            }
            if ui.button("重试初始化").primary().clicked() {
                self.initialize_paths();
                self.ensure_worker_started(ui.waker());
            }
        });
    }
}

fn task_icon(task: &Task) -> IconName {
    if task.bittorrent.is_some() || task.name().starts_with("magnet") {
        return IconName::Globe;
    }
    let name = task.name().to_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" => IconName::FileArchive,
        "mp4" | "mkv" | "avi" | "mov" | "flv" | "webm" | "wmv" => IconName::FileVideo,
        "mp3" | "flac" | "wav" | "ogg" | "m4a" => IconName::FileAudio,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" => IconName::FileImage,
        "pdf" | "doc" | "docx" | "txt" | "md" | "epub" => IconName::FileText,
        "exe" | "msi" | "dmg" | "apk" | "iso" => IconName::FilePackage,
        "rs" | "js" | "ts" | "json" | "html" | "css" | "py" | "java" => IconName::FileCode,
        _ => IconName::File,
    }
}

fn render_task_row(ui: &mut Ui<'_>, task: &Task, actions: &mut Vec<TaskAction>) {
    let accent = ui.theme().accent;
    let accent_fg = ui.theme().accent_foreground;
    let muted_bg = ui.theme().muted;
    let danger_color = ui.theme().danger;
    let success_color = ui.theme().success;

    ui.row().w_fill().h_fill().px(14).py(10).gap(12).items_center().bg_surface().bordered().rounded_lg().children(|ui| {
        // 文件类型图标徽标
        ui.column()
            .style(Style::column().w(42).h(42).bg(muted_bg).rounded(10.0).justify_center().items_center())
            .children(|ui| {
                ui.icon(task_icon(task)).size(21).text_color(accent);
            });

        // 中间主信息列
        ui.column().w_fill().gap(6).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text(task.name()).font_semibold().truncate().w_fill();
                match task.status.as_str() {
                    "complete" => {
                        ui.badge(task.status_label()).success();
                    }
                    "active" => {
                        ui.badge(task.status_label());
                    }
                    "error" => {
                        ui.badge(task.status_label()).danger();
                    }
                    _ => {
                        ui.badge(task.status_label());
                    }
                }
            });

            ui.row().w_fill().items_center().gap(10).children(|ui| {
                // 始终使用确定进度：总大小未知时按 0% 画空进度条，避免 CPUI progress(None) 触发跑马灯动画与持续重绘。
                ui.progress(Some(task.progress().unwrap_or(0.0))).w_fill();
                ui.text(task.percent_text()).text_sm().muted().w(44).text_align(cpui::Align::End);
            });

            ui.row().w_fill().items_center().justify_between().gap(12).children(|ui| {
                ui.text(format_args!(
                    "{} / {}",
                    format_bytes(task.completed_bytes()),
                    format_bytes(task.total_bytes())
                ))
                .text_sm()
                .muted();
                if task.status == "active" {
                    ui.row().gap(10).items_center().children(|ui| {
                        ui.text(format_speed(task.download_bps())).text_sm().text_color(accent).font_semibold();
                        ui.text(format_eta(task)).text_sm().muted();
                    });
                } else if task.status == "error" && !task.error_message.is_empty() {
                    ui.text(format_args!("错误码 {}：{}", task.error_code, task.error_message))
                        .text_sm()
                        .text_color(danger_color)
                        .line_clamp(1);
                } else if task.status == "complete" {
                    ui.icon(IconName::Check).size(14).text_color(success_color);
                }
            });
        });

        // 右侧固定宽度操作列（图标按钮 + 悬浮提示，纵向对齐）
        ui.row().w(112).justify_end().gap(4).items_center().children(|ui| {
            match task.status.as_str() {
                "active" => {
                    if ui.button("暂停").icon(IconName::Pause).ghost().small().icon_only().tooltip("暂停任务").clicked() {
                        actions.push(TaskAction::Pause(task.gid.clone()));
                    }
                }
                "paused" | "waiting" => {
                    if ui.button("继续").icon(IconName::Play).primary().small().icon_only().tooltip("继续下载").clicked() {
                        actions.push(TaskAction::Unpause(task.gid.clone()));
                    }
                }
                "error" => {
                    if ui.button("重试").icon(IconName::Refresh).primary().small().icon_only().tooltip("重试任务").clicked() {
                        actions.push(TaskAction::Retry(task.gid.clone()));
                    }
                }
                _ => {}
            }
            let has_folder = task.folder_path().is_some();
            if ui.button("打开目录").icon(IconName::FolderOpen).ghost().small().icon_only().disabled(!has_folder).tooltip("打开所在目录").clicked() {
                if let Some(dir) = task.folder_path() {
                    actions.push(TaskAction::OpenDir(dir));
                }
            }
            if ui.button("移除").icon(IconName::Trash).ghost().small().icon_only().tooltip("移除任务").clicked() {
                actions.push(TaskAction::AskRemove {
                    gid: task.gid.clone(),
                    name: task.name(),
                });
            }
        });
        let _ = accent_fg;
    });
}

impl App for DownloaderApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        self.handle_desktop_events(app);

        if app.windows().is_empty() {
            app.quit();
            return;
        }

        if self.close_flag && self.close_started_at.is_none() {
            self.start_async_close(app.waker());
        }

        if let Some(started) = self.close_started_at {
            if !self.close_window_hidden {
                app.hide_window(Window::MAIN);
                self.close_window_hidden = true;
            }
            let worker_done = match self.close_rx.as_mut() {
                Some(rx) => match rx.try_recv() {
                    Ok(()) | Err(TryRecvError::Disconnected) => true,
                    Err(TryRecvError::Empty) => false,
                },
                None => true,
            };
            if close_should_finish(worker_done, started.elapsed()) {
                app.quit();
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.waker = Some(ui.waker());
        #[cfg(windows)]
        prevent_white_background_erase(ui.theme().is_dark());
        if self.close_flag && self.close_started_at.is_none() {
            self.start_async_close(ui.waker());
        }
        if self.close_started_at.is_some() && !self.close_window_hidden {
            ui.hide_window();
            self.close_window_hidden = true;
        } else if self.tray_hide_pending {
            ui.hide_window();
            self.tray_hide_pending = false;
        }
        if !self.appearance_applied {
            ui.set_appearance(appearance_from_code(self.config.theme));
            self.appearance_applied = true;
        }
        self.ensure_worker_started(ui.waker());
        self.drain_worker_events();
        self.handle_file_dialogs(ui);

        for _ in 0..4 {
            let Some(t) = self.notices.pop_front() else {
                break;
            };
            let toast = ui.toast(t.title);
            let toast = match t.detail {
                Some(d) => toast.description(d),
                None => toast,
            };
            match t.kind {
                ToastKind::Success => {
                    toast.success();
                }
                ToastKind::Info => {
                    drop(toast);
                }
                ToastKind::Warning => {
                    toast.warning();
                }
                ToastKind::Error => {
                    toast.danger();
                }
            }
        }
        if !self.notices.is_empty() {
            ui.request_repaint_after(Duration::from_millis(300));
        }
        ui.request_repaint_after(Duration::from_millis(800));

        if self.startup_error.is_some() && self.cmd_tx.is_none() {
            self.render_startup_fatal(ui);
        } else {
            self.render_main(ui);
        }
        // 悬浮在窗口右上角的控制按钮（绝对定位，覆盖在所有页面右上角同一位置）
        self.render_window_controls(ui);
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        // Alt+F4 / 任务栏关闭：若开启“关闭到托盘”，拦截关闭改为隐藏到托盘。
        if self.should_hide_to_tray() {
            self.tray_hide_pending = true;
            if let Some(w) = self.waker.clone() {
                w.wake();
            }
            return false;
        }
        self.close_flag = true;
        if self.close_started_at.is_none() {
            if let Some(w) = self.waker.clone() {
                self.start_async_close(w);
            }
        }
        false
    }
}

impl Drop for DownloaderApp {
    fn drop(&mut self) {
        // 先释放托盘图标（Drop 自动移除通知区域图标）并交出单实例占用。
        self.tray = None;
        self.single_instance = None;
        self.shutdown_flag.store(true, Ordering::Relaxed);
        self.cmd_tx = None;
        self.evt_tx_keep = None;
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;

    #[test]
    fn close_finishes_on_worker_done_or_deadline() {
        assert!(!close_should_finish(false, Duration::from_millis(500)));
        assert!(close_should_finish(true, Duration::from_millis(500)));
        assert!(close_should_finish(false, Duration::from_secs(9)));
    }

    #[test]
    fn search_matches_name_dir_or_uri() {
        let t: Task = serde_json::from_value(serde_json::json!({
            "gid": "g1",
            "status": "active",
            "dir": "D:/Downloads",
            "files": [{"path": "D:/Downloads/Ubuntu.iso", "uris": [{"uri": "https://example.com/ubuntu.iso"}]}]
        }))
        .unwrap();
        assert!(task_matches_search(&t, "ubuntu"));
        assert!(task_matches_search(&t, "EXAMPLE.com"));
        assert!(task_matches_search(&t, "D:/downloads"));
        assert!(!task_matches_search(&t, "archlinux"));
        assert!(task_matches_search(&t, "  "));
    }
}
