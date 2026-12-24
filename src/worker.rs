use crate::config::{AppConfig, AppPaths};
use crate::process::{spawn_engine, stop_engine, RunningEngine};
use crate::rpc::{AddUriSpec, RpcClient};
use crate::state::{parse_url_lines, Task};
use cpui::Waker;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineState {
    Starting,
    Running,
    Stopped,
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Debug)]
pub enum WorkerEvent {
    Status { state: EngineState, port: Option<u16> },
    Snapshot { download_bps: u64, upload_bps: u64, tasks: Vec<Task> },
    Toast { title: String, detail: Option<String>, kind: ToastKind },
}

#[derive(Debug)]
pub enum WorkerCommand {
    AddUris { urls: Vec<String>, dir: String, out: String, split: u32 },
    Pause(String),
    Unpause(String),
    PauseAll,
    UnpauseAll,
    SaveSession,
    Remove { gid: String, delete_file: bool },
    Retry(String),
    UpdateSettings(AppConfig),
    Restart,
    Shutdown { reply: Sender<()> },
}

pub fn spawn_worker(
    initial_config: AppConfig,
    paths: AppPaths,
    cmd_rx: Receiver<WorkerCommand>,
    event_tx: Sender<WorkerEvent>,
    waker: Waker,
    shutdown_flag: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut worker = Worker {
            config: initial_config,
            paths,
            cmd_rx,
            event_tx,
            waker,
            shutdown_flag,
            engine: None,
            next_retry: Instant::now(),
            last_poll: Instant::now() - Duration::from_secs(10),
            poll_failures: 0,
        };
        worker.run();
        stop_engine(&mut worker.engine);
        // 若 shutdown_flag 先触发导致循环提前退出，仍应答队列中等待的关闭请求。
        while let Ok(cmd) = worker.cmd_rx.try_recv() {
            if let WorkerCommand::Shutdown { reply } = cmd {
                let _ = reply.send(());
            }
        }
    })
}

struct Worker {
    config: AppConfig,
    paths: AppPaths,
    cmd_rx: Receiver<WorkerCommand>,
    event_tx: Sender<WorkerEvent>,
    waker: Waker,
    shutdown_flag: Arc<AtomicBool>,
    engine: Option<RunningEngine>,
    next_retry: Instant,
    last_poll: Instant,
    poll_failures: u32,
}

impl Worker {
    fn emit(&self, ev: WorkerEvent) {
        let _ = self.event_tx.send(ev);
        self.waker.wake();
    }

    fn toast(&self, title: impl Into<String>, detail: Option<String>, kind: ToastKind) {
        self.emit(WorkerEvent::Toast {
            title: title.into(),
            detail,
            kind,
        });
    }

    fn set_status(&self, state: EngineState) {
        let port = self.engine.as_ref().map(|e| e.port);
        self.emit(WorkerEvent::Status { state, port });
    }

    fn with_rpc<F, T>(&mut self, f: F) -> Result<T, String>
    where
        F: FnOnce(&mut RpcClient) -> Result<T, String>,
    {
        match self.engine.as_mut() {
            Some(eng) => f(&mut eng.rpc),
            None => Err("aria2c 尚未连接，请稍后再试".to_string()),
        }
    }

    fn poll_now(&mut self) -> bool {
        let result = self.with_rpc(|rpc| rpc.poll_snapshot().map_err(|e| e.to_string()));
        match result {
            Ok(data) => {
                self.poll_failures = 0;
                self.last_poll = Instant::now();
                self.emit(WorkerEvent::Snapshot {
                    download_bps: data.download_bps,
                    upload_bps: data.upload_bps,
                    tasks: data.tasks,
                });
                true
            }
            Err(_) => false,
        }
    }

    fn run(&mut self) {
        loop {
            if self.shutdown_flag.load(Ordering::Relaxed) {
                self.set_status(EngineState::Stopped);
                break;
            }

            if self.engine.is_none() && Instant::now() >= self.next_retry {
                self.set_status(EngineState::Starting);
                match spawn_engine(&self.config, &self.paths, &self.shutdown_flag) {
                    Ok(eng) => {
                        self.engine = Some(eng);
                        self.poll_failures = 0;
                        self.last_poll = Instant::now() - Duration::from_secs(10);
                        self.poll_now();
                        self.set_status(EngineState::Running);
                    }
                    Err(e) => {
                        if self.shutdown_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        self.set_status(EngineState::Error(e.clone()));
                        self.toast("aria2c 启动失败", Some(e), ToastKind::Error);
                        self.next_retry = Instant::now() + Duration::from_secs(8);
                    }
                }
            }

            match self.cmd_rx.recv_timeout(Duration::from_millis(150)) {
                Ok(cmd) => {
                    if self.handle_command(cmd) {
                        break;
                    }
                    // 尽快排空已积压的命令
                    while let Ok(next) = self.cmd_rx.try_recv() {
                        if self.handle_command(next) {
                            self.shutdown_flag.store(true, Ordering::Relaxed);
                            return;
                        }
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    break;
                }
            }

            // 关闭标志一旦置位，不再发起新一轮健康轮询，尽快进入退出清理。
            if self.shutdown_flag.load(Ordering::Relaxed) {
                continue;
            }

            // 健康检查与定时轮询
            let mut exited = false;
            if let Some(eng) = self.engine.as_mut() {
                match eng.child.try_wait() {
                    Ok(Some(status)) => {
                        exited = true;
                        self.toast(
                            "aria2c 意外退出",
                            Some(format!("退出状态：{status}，正在自动重启…")),
                            ToastKind::Warning,
                        );
                    }
                    Err(_) => {
                        exited = true;
                    }
                    Ok(None) => {}
                }
            }
            if exited {
                stop_engine(&mut self.engine);
                self.set_status(EngineState::Starting);
                self.next_retry = Instant::now() + Duration::from_secs(2);
                continue;
            }

            if self.engine.is_some() && self.last_poll.elapsed() >= Duration::from_millis(900) {
                if !self.poll_now() {
                    self.poll_failures += 1;
                    if self.poll_failures >= 5 {
                        self.toast(
                            "与 aria2c 的通信中断",
                            Some("正在重启下载内核…".to_string()),
                            ToastKind::Warning,
                        );
                        stop_engine(&mut self.engine);
                        self.poll_failures = 0;
                        self.set_status(EngineState::Starting);
                        self.next_retry = Instant::now() + Duration::from_secs(2);
                    }
                }
            }
        }
    }

    /// 返回 true 表示收到 Shutdown，主循环应退出。
    fn handle_command(&mut self, cmd: WorkerCommand) -> bool {
        match cmd {
            WorkerCommand::Shutdown { reply } => {
                self.shutdown_flag.store(true, Ordering::Relaxed);
                self.set_status(EngineState::Stopped);
                stop_engine(&mut self.engine);
                let _ = reply.send(());
                true
            }
            WorkerCommand::Restart => {
                if !self.shutdown_flag.load(Ordering::Relaxed) {
                    stop_engine(&mut self.engine);
                    self.poll_failures = 0;
                    self.next_retry = Instant::now();
                    self.set_status(EngineState::Starting);
                }
                false
            }
            WorkerCommand::UpdateSettings(new_cfg) => {
                let restart_needed = settings_need_engine_restart(&self.config, &new_cfg);
                self.config = new_cfg;
                if restart_needed {
                    if let Err(e) = self.paths.write_aria2_conf(&self.config) {
                        self.toast("写入 aria2.conf 失败", Some(e), ToastKind::Error);
                    }
                    stop_engine(&mut self.engine);
                    self.next_retry = Instant::now();
                    self.set_status(EngineState::Starting);
                    self.toast("配置已保存并生效", Some("已更新 aria2.conf，正在重启下载内核使全部参数生效".to_string()), ToastKind::Success);
                } else {
                    let opts = serde_json::json!({
                        "dir": self.config.download_dir,
                        "max-concurrent-downloads": self.config.max_concurrent_downloads.to_string(),
                    });
                    match self.with_rpc(|rpc| rpc.change_global_option(opts)) {
                        Ok(()) => self.toast("设置已生效", None, ToastKind::Success),
                        Err(e) => self.toast("设置已保存，但应用到运行中的 aria2c 失败", Some(e), ToastKind::Warning),
                    }
                    self.poll_now();
                }
                false
            }
            WorkerCommand::AddUris { urls, dir, out, split } => {
                let (valid, invalid) = parse_url_lines(&urls.join("\n"));
                let specs: Vec<AddUriSpec> = valid
                    .iter()
                    .map(|u| AddUriSpec {
                        urls: vec![u.clone()],
                        dir: dir.clone(),
                        out: if valid.len() == 1 { Some(out.clone()) } else { None },
                        split,
                    })
                    .collect();

                if specs.is_empty() {
                    self.toast("没有可添加的有效链接", None, ToastKind::Warning);
                    return false;
                }
                match self.with_rpc(|rpc| Ok(rpc.add_uris(&specs))) {
                    Ok(results) => {
                        let ok_count = results.iter().filter(|r| r.is_ok()).count();
                        let fail_count = results.len() - ok_count;
                        let first_err = results.iter().filter_map(|r| r.as_ref().err().cloned()).next();
                        thread::sleep(Duration::from_millis(100));
                        self.poll_now();
                        if fail_count == 0 {
                            self.toast(format!("已添加 {} 个下载任务", ok_count), None, ToastKind::Success);
                        } else if ok_count == 0 {
                            self.toast("添加下载失败".to_string(), first_err.or_else(|| Some("全部链接添加失败".to_string())), ToastKind::Error);
                        } else {
                            let mut detail = format!("成功 {ok_count} 个，失败 {fail_count} 个");
                            if let Some(err) = first_err {
                                detail.push_str(&format!("：{err}"));
                            }
                            if !invalid.is_empty() {
                                detail.push_str(&format!("；忽略无效输入 {}", invalid.len()));
                            }
                            self.toast("部分任务添加失败", Some(detail), ToastKind::Warning);
                        }
                    }
                    Err(e) => self.toast("添加任务失败", Some(e), ToastKind::Error),
                }
                false
            }
            WorkerCommand::Pause(gid) => {
                match self.with_rpc(|rpc| rpc.pause(&gid)) {
                    Ok(()) => {
                        thread::sleep(Duration::from_millis(100));
                        self.poll_now();
                    }
                    Err(e) => self.toast("暂停失败", Some(e), ToastKind::Error),
                }
                false
            }
            WorkerCommand::Unpause(gid) => {
                match self.with_rpc(|rpc| rpc.unpause(&gid)) {
                    Ok(()) => {
                        thread::sleep(Duration::from_millis(100));
                        self.poll_now();
                    }
                    Err(e) => self.toast("继续下载失败", Some(e), ToastKind::Error),
                }
                false
            }
            WorkerCommand::PauseAll => {
                match self.with_rpc(|rpc| rpc.pause_all()) {
                    Ok(()) => {
                        thread::sleep(Duration::from_millis(150));
                        self.poll_now();
                        self.toast("已请求暂停全部任务", None, ToastKind::Success);
                    }
                    Err(e) => self.toast("全部暂停失败", Some(e), ToastKind::Error),
                }
                false
            }
            WorkerCommand::UnpauseAll => {
                match self.with_rpc(|rpc| rpc.unpause_all()) {
                    Ok(()) => {
                        thread::sleep(Duration::from_millis(150));
                        self.poll_now();
                        self.toast("已请求恢复全部任务", None, ToastKind::Success);
                    }
                    Err(e) => self.toast("全部继续失败", Some(e), ToastKind::Error),
                }
                false
            }
            WorkerCommand::SaveSession => {
                match self.with_rpc(|rpc| rpc.save_session()) {
                    Ok(()) => self.toast("已保存下载会话（session.txt）", None, ToastKind::Success),
                    Err(e) => self.toast("保存会话失败", Some(e), ToastKind::Error),
                }
                false
            }
            WorkerCommand::Remove { gid, delete_file } => {
                self.remove_task(&gid, delete_file);
                false
            }
            WorkerCommand::Retry(gid) => {
                self.retry_task(&gid);
                false
            }
        }
    }

    fn remove_task(&mut self, gid: &str, delete_file: bool) {
        let detail = self.with_rpc(|rpc| rpc.tell_status(gid));
        let task: Option<Task> = detail.ok();
        let running = task
            .as_ref()
            .is_some_and(|t| matches!(t.status.as_str(), "active" | "waiting" | "paused"));

        let remove_res = if running {
            self.with_rpc(|rpc| {
                rpc.force_remove(gid)?;
                Ok(())
            })
        } else {
            self.with_rpc(|rpc| rpc.remove_download_result(gid))
        };

        match remove_res {
            Ok(()) => {
                thread::sleep(Duration::from_millis(200));
                self.with_rpc(|rpc| rpc.remove_download_result(gid)).ok();
                self.poll_now();

                let mut deleted_note = None;
                if delete_file {
                    let path_opt = task.as_ref().and_then(|t| t.single_file_path());
                    match path_opt {
                        Some(p) => deleted_note = Some(delete_single_file(&p)),
                        None => deleted_note = Some("多文件任务仅移除了下载记录，磁盘文件已保留（避免误删）。".to_string()),
                    }
                }
                self.toast("任务已移除", deleted_note, ToastKind::Success);
            }
            Err(e) => self.toast("移除任务失败", Some(e), ToastKind::Error),
        }
    }

    fn retry_task(&mut self, gid: &str) {
        let info = self.with_rpc(|rpc| rpc.tell_status(gid));
        let Ok(task) = info else {
            self.toast("获取原任务信息失败", None, ToastKind::Error);
            return;
        };
        let mut uris = task.source_uris();
        if uris.is_empty() {
            self.toast("找不到该任务的原始链接", Some("请在“新建下载”中手动重新输入链接。".to_string()), ToastKind::Warning);
            return;
        }
        if uris.len() > 1 {
            uris.truncate(1);
        }
        let is_magnet = uris[0].to_ascii_lowercase().starts_with("magnet:");
        let out = if !is_magnet { task.suggested_out() } else { None };
        let dir = if task.dir.trim().is_empty() { self.config.download_dir.clone() } else { task.dir.clone() };
        let spec = AddUriSpec {
            urls: uris,
            dir,
            out,
            split: self.config.default_split,
        };
        let add_result = self
            .with_rpc(|rpc| Ok(rpc.add_uris(&[spec])))
            .and_then(|mut v| v.pop().unwrap_or_else(|| Err("添加返回为空".to_string())));

        match add_result {
            Ok(_) => {
                if matches!(task.status.as_str(), "active" | "waiting" | "paused") {
                    let _ = self.with_rpc(|rpc| rpc.force_remove(gid));
                } else {
                    let _ = self.with_rpc(|rpc| rpc.remove_download_result(gid));
                }
                thread::sleep(Duration::from_millis(150));
                self.poll_now();
                self.toast("已重新添加任务", None, ToastKind::Success);
            }
            Err(e) => self.toast("重试失败", Some(e), ToastKind::Error),
        }
    }
}

pub fn settings_need_engine_restart(old: &AppConfig, new: &AppConfig) -> bool {
    let mut a = old.clone();
    let mut b = new.clone();
    // 主题、导入标记与关闭到托盘开关均不影响 aria2 内核。
    a.theme = 0;
    b.theme = 0;
    a.aria2_conf_imported = false;
    b.aria2_conf_imported = false;
    a.close_to_tray = false;
    b.close_to_tray = false;
    a != b
}

fn delete_single_file(path_str: &str) -> String {
    let path = PathBuf::from(path_str);
    let mut last_err = None;
    for _ in 0..5 {
        match fs::remove_file(&path) {
            Ok(()) => {
                let ctrl = PathBuf::from(format!("{}.aria2", path.display()));
                if ctrl.is_file() {
                    let _ = fs::remove_file(ctrl);
                }
                return "已同时删除下载文件".to_string();
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return "文件已不存在，无需删除".to_string();
            }
            Err(e) => {
                last_err = Some(e);
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
    format!("任务已移除，但删除文件失败：{}", last_err.map(|e| e.to_string()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_only_when_engine_config_changes() {
        let base = AppConfig::default();
        let mut theme_only = base.clone();
        theme_only.theme = 2;
        assert!(!settings_need_engine_restart(&base, &theme_only));

        let mut dir_changed = base.clone();
        dir_changed.download_dir = "D:\\other".to_string();
        assert!(settings_need_engine_restart(&base, &dir_changed));

        let mut port_changed = base.clone();
        port_changed.rpc_port = 63454;
        assert!(settings_need_engine_restart(&base, &port_changed));

        let mut tray_only = base.clone();
        tray_only.close_to_tray = !base.close_to_tray;
        assert!(!settings_need_engine_restart(&base, &tray_only));

        // 旧版 config.json 没有 close_to_tray 字段时按 false 兼容读取。
        let mut json = serde_json::to_value(&base).unwrap();
        json.as_object_mut().unwrap().remove("close_to_tray");
        let legacy: AppConfig = serde_json::from_value(json).unwrap();
        assert!(!legacy.close_to_tray);

        let mut secret_changed = base.clone();
        secret_changed.rpc_secret = "new-secret".to_string();
        assert!(settings_need_engine_restart(&base, &secret_changed));

        let mut cors_changed = base.clone();
        cors_changed.rpc_allow_origin_all = !base.rpc_allow_origin_all;
        assert!(settings_need_engine_restart(&base, &cors_changed));

        let mut bin_changed = base.clone();
        bin_changed.aria2_path = "other\\aria2c.exe".to_string();
        assert!(settings_need_engine_restart(&base, &bin_changed));
    }
}
