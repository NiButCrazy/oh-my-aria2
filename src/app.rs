mod settings_page;

use crate::config::{find_template_conf, rpc_url, AppConfig, AppPaths};
use crate::process::open_in_file_manager;
use crate::state::{format_bytes, format_eta, format_speed, parse_url_lines, Filter, Task};
use crate::worker::{
    spawn_worker, EngineState, ToastKind, WorkerCommand, WorkerEvent,
};
use cpui::{
    App, AppControl, Appearance, FileDialog, IconName, Locale, Options, Style, Ui, Waker, Window,
};
use settings_page::SettingsDraft;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

pub fn window_options(theme: u8) -> Options {
    Options::new("Oh My Aria2")
        .size(1220, 780)
        .min_size(980, 620)
        .centered()
        .decorations(false)
        .locale(Locale::zh_cn())
        .appearance(appearance_from_code(theme))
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

    // 删除确认
    pending_remove: Option<(String, String)>,
    remove_delete_file: bool,
}

impl DownloaderApp {
    pub fn new() -> Self {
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
            new_urls: String::new(),
            new_dir: default_cfg.download_dir.clone(),
            new_out: String::new(),
            new_split: default_cfg.default_split,
            new_tried: false,
            settings_draft: SettingsDraft::from_config(&default_cfg),
            settings_tab: 0,
            settings_error: None,
            pending_remove: None,
            remove_delete_file: false,
        };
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

    fn render_title_bar(&mut self, ui: &mut Ui<'_>) {
        let maximized = ui.window_maximized();
        ui.row()
            .w_fill()
            .h(38)
            .px(14)
            .items_center()
            .justify_between()
            .drag_window()
            .children(|ui| {
                ui.row().gap(8).items_center().children(|ui| {
                    let accent = ui.theme().accent;
                    ui.icon(IconName::Download).size(15).text_color(accent);
                    ui.text("Oh My Aria2").font_semibold().text_sm();
                });

                ui.row().gap(2).items_center().children(|ui| {
                    if ui
                        .button("最小化")
                        .icon(IconName::Minus)
                        .ghost()
                        .icon_only()
                        .w(40)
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
                        .w(40)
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
                        .w(40)
                        .tab_stop(false)
                        .tooltip("关闭")
                        .clicked()
                    {
                        self.close_flag = true;
                        ui.hide_window();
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
            // ── 左侧导航栏（Motrix / AriaNg 风格）──
            // 背景使用 surface，保证 selected 项的 muted 高亮能清晰显示出来。
            ui.column().w(212).h_fill().p(12).gap(4).bg_surface().children(|ui| {
                // 品牌区
                ui.row().w_fill().gap(10).px(4).pt(4).pb(12).items_center().children(|ui| {
                    let accent = ui.theme().accent;
                    let accent_fg = ui.theme().accent_foreground;
                    ui.column()
                        .style(Style::column().w(34).h(34).bg(accent).rounded(9.0).justify_center().items_center())
                        .children(|ui| {
                            ui.icon(IconName::Download).size(19).text_color(accent_fg);
                        });
                    ui.column().gap(1).children(|ui| {
                        ui.text("Oh My Aria2").font_bold().text_sm();
                        ui.text("aria2 下载器").text_sm().muted();
                    });
                });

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
                ui.sidebar_item(&mut nav, NavSelection::All, "全部任务").icon(IconName::Layers).badge(all_count.to_string());
                ui.sidebar_item(&mut nav, NavSelection::Active, "下载中").icon(IconName::ArrowDown).badge(active_count.to_string());
                ui.sidebar_item(&mut nav, NavSelection::Waiting, "等待 / 暂停").icon(IconName::Pause).badge(waiting_count.to_string());
                ui.sidebar_item(&mut nav, NavSelection::Complete, "已完成").icon(IconName::Check).badge(complete_count.to_string());
                ui.sidebar_item(&mut nav, NavSelection::Error, "错误").icon(IconName::Alert).badge(error_count.to_string());

                ui.spacer();

                ui.sidebar_label("系统");
                ui.sidebar_item(&mut nav, NavSelection::Settings, "配置设置").icon(IconName::Settings);

                if nav != current_nav {
                    nav.apply(&mut self.page, &mut self.filter);
                    if nav == NavSelection::Settings {
                        self.load_settings_draft();
                    }
                }

                // 主题快速切换行
                ui.row().w_fill().justify_between().items_center().px(8).pt(6).children(|ui| {
                    ui.text("外观主题").text_sm().muted();
                    let icon = match self.config.theme {
                        1 => IconName::Sun,
                        2 => IconName::Moon,
                        _ => IconName::Sun,
                    };
                    if ui.button("切换深浅色").icon(icon).ghost().small().icon_only().tooltip("切换浅色 / 深色主题").clicked() {
                        let next = if self.config.theme == 2 { 1 } else { 2 };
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

        ui.column().w_fill().h_fill().p(20).pb(0).gap(12).children(|ui| {
            // 页面标题 + 搜索框
            ui.row().w_fill().items_center().justify_between().gap(12).children(|ui| {
                ui.column().gap(2).children(|ui| {
                    ui.text(page_title).font_bold().text_size(20.0);
                    ui.text(format_args!("显示 {visible_count} 个任务 · 运行中 {}", self.tasks.iter().filter(|t| t.status == "active").count()))
                        .text_sm()
                        .muted();
                });
                ui.row().gap(8).items_center().children(|ui| {
                    if !self.search_query.is_empty()
                        && ui.button("清空搜索").icon(IconName::Close).ghost().icon_only().small().tooltip("清空搜索").clicked()
                    {
                        self.search_query.clear();
                    }
                    ui.text_input(&mut self.search_query).placeholder("搜索文件名、链接或目录…").w(210);
                });
            });

            // 快捷操作工具条
            ui.row().w_fill().items_center().justify_between().gap(8).children(|ui| {
                ui.row().gap(6).items_center().children(|ui| {
                    if ui.button("全部暂停").outline().small().icon(IconName::Pause).disabled(!running).clicked() {
                        self.send_cmd(WorkerCommand::PauseAll);
                    }
                    if ui.button("全部继续").outline().small().icon(IconName::Play).disabled(!running).clicked() {
                        self.send_cmd(WorkerCommand::UnpauseAll);
                    }
                });
                ui.row().gap(6).items_center().children(|ui| {
                    if ui.button("重启内核").ghost().small().icon(IconName::RotateCcw).icon_only().tooltip("重启 aria2 内核").disabled(self.cmd_tx.is_none()).clicked() {
                        self.send_cmd(WorkerCommand::Restart);
                        self.push_toast("正在重启 aria2c…", None, ToastKind::Info);
                    }
                    if ui.button("新建下载").primary().small().icon(IconName::Plus).disabled(!running).clicked() {
                        if self.new_dir.trim().is_empty() {
                            self.new_dir = self.config.download_dir.clone();
                        }
                        self.new_tried = false;
                        ui.open_dialog("new_task");
                    }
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
                    ui.text(format!("内核异常：{msg}（会自动重试，也可点击右侧重启内核或到配置设置检查路径）"))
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

        ui.separator();
        ui.row().w_fill().h(34).px(14).items_center().justify_between().gap(12).bg_muted().children(|ui| {
            ui.row().gap(14).items_center().children(|ui| {
                ui.row().gap(5).items_center().children(|ui| {
                    ui.icon(IconName::Circle).size(10).text_color(dot_color);
                    ui.text(state_text).text_sm();
                });
                ui.row().gap(4).items_center().children(|ui| {
                    ui.icon(IconName::ArrowDown).size(13).text_color(success);
                    ui.text(format_speed(self.download_bps)).text_sm().font_semibold();
                });
                ui.row().gap(4).items_center().children(|ui| {
                    ui.icon(IconName::ArrowUp).size(13).text_color(muted_fg);
                    ui.text(format_speed(self.upload_bps)).text_sm().muted();
                });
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
        if self.close_flag && self.close_started_at.is_none() {
            self.start_async_close(ui.waker());
        }
        if self.close_started_at.is_some() && !self.close_window_hidden {
            ui.hide_window();
            self.close_window_hidden = true;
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

        ui.column().fill().gap(0).children(|ui| {
            self.render_title_bar(ui);
            if self.startup_error.is_some() && self.cmd_tx.is_none() {
                self.render_startup_fatal(ui);
            } else {
                self.render_main(ui);
            }
        });
    }

    fn close_requested(&mut self, _window: Window) -> bool {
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
