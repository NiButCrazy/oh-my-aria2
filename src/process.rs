use crate::config::{resolve_aria2_binary, AppConfig, AppPaths};
use crate::rpc::RpcClient;
use rand::distributions::{Alphanumeric, DistString};
use std::ffi::OsString;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct RunningEngine {
    pub child: Child,
    pub rpc: RpcClient,
    pub port: u16,
    pub secret: String,
}

impl Drop for RunningEngine {
    fn drop(&mut self) {
        // 兜底：进程对象被直接丢弃时绝不残留 aria2c 子进程。
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub fn generate_secret() -> String {
    Alphanumeric.sample_string(&mut rand::thread_rng(), 24)
}

pub fn build_launch_args(
    config: &AppConfig,
    session_file: &Path,
    log_file: &Path,
    conf_file: &Path,
    port: u16,
    secret: &str,
) -> Vec<OsString> {
    vec![
        format!("--conf-path={}", conf_file.display()).into(),
        "--enable-rpc=true".into(),
        format!("--rpc-listen-all={}", config.rpc_listen_all).into(),
        format!("--rpc-allow-origin-all={}", config.rpc_allow_origin_all).into(),
        format!("--rpc-listen-port={port}").into(),
        format!("--rpc-secret={secret}").into(),
        format!("--dir={}", config.download_dir).into(),
        format!("--continue={}", config.continue_download).into(),
        format!("--save-session={}", session_file.display()).into(),
        format!("--input-file={}", session_file.display()).into(),
        "--auto-file-renaming=true".into(),
        format!("--log={}", log_file.display()).into(),
        "--log-level=warn".into(),
    ]
}

pub fn spawn_engine(
    config: &AppConfig,
    paths: &AppPaths,
    shutdown_flag: &AtomicBool,
) -> Result<RunningEngine, String> {
    paths.ensure_writable()?;
    paths.write_aria2_conf(config)?;
    fs::create_dir_all(&config.download_dir)
        .map_err(|e| format!("无法创建下载目录 {}：{e}", config.download_dir))?;
    let bin: PathBuf = resolve_aria2_binary(&config.aria2_path, &paths.exe_dir)?;
    let port = config.rpc_port.max(1024);
    // 预检端口占用，给出比 aria2 闪退更清晰的错误说明。
    let bind_host = if config.rpc_listen_all { "0.0.0.0" } else { "127.0.0.1" };
    let listener = TcpListener::bind((bind_host, port)).map_err(|e| {
        format!(
            "RPC 端口 {port} 已被占用（{e}）。请在“设置”中更换 RPC 端口，或关闭占用该端口的程序后重试。"
        )
    })?;
    drop(listener);

    let secret = if config.rpc_secret.trim().is_empty() {
        generate_secret()
    } else {
        config.rpc_secret.trim().to_string()
    };
    let args = build_launch_args(
        config,
        &paths.session_file,
        &paths.log_file,
        &paths.aria2_conf_file,
        port,
        &secret,
    );

    let mut cmd = Command::new(&bin);
    cmd.args(&args)
        .current_dir(&paths.data_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().map_err(|e| {
        format!(
            "启动 aria2c 失败（路径：{}）：{e}\n请在设置中检查 aria2c 路径是否正确。",
            bin.display()
        )
    })?;

    let mut ready_rpc = RpcClient::new(port, &secret, Duration::from_millis(900))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if shutdown_flag.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("启动已取消".to_string());
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "aria2c 启动后立即退出（状态 {status}）。请检查日志文件：{}",
                paths.log_file.display()
            ));
        }
        if let Ok(ver) = ready_rpc.get_version() {
            let rpc = RpcClient::new(port, &secret, Duration::from_secs(4))?;
            let mut engine = RunningEngine {
                child,
                rpc,
                port,
                secret: secret.clone(),
            };
            let opts = serde_json::json!({
                "dir": config.download_dir,
                "max-concurrent-downloads": config.max_concurrent_downloads.to_string(),
            });
            // 全局参数应用失败不阻断启动，后续轮询仍可用。
            let _ = engine.rpc.change_global_option(opts);
            let _ = ver;
            return Ok(engine);
        }
        thread::sleep(Duration::from_millis(200));
    }

    let _ = child.kill();
    let _ = child.wait();
    Err(format!(
        "aria2c 已启动但 15 秒内未响应 RPC，日志见 {}",
        paths.log_file.display()
    ))
}

/// 优雅关闭 aria2（先保存会话），超时再强制终止；总耗时控制在几秒内，不做长时间阻塞。
pub fn stop_engine(engine: &mut Option<RunningEngine>) {
    let Some(mut eng) = engine.take() else {
        return;
    };
    // 用独立短超时客户端发关闭请求，避免被普通轮询的 4 秒超时拖住。
    if let Ok(mut quick_rpc) = RpcClient::new(eng.port, &eng.secret, Duration::from_millis(1200)) {
        let _ = quick_rpc.shutdown(false);
    }
    let deadline = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < deadline {
        match eng.child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(_) => break,
        }
    }
    let _ = eng.child.kill();
    let _ = eng.child.wait();
}

/// 用 Windows 资源管理器打开目录或定位文件。
pub fn open_in_file_manager(path: &str) -> Result<(), String> {
    let p = Path::new(path);
    #[cfg(windows)]
    {
        let mut cmd = Command::new("explorer.exe");
        if p.is_file() {
            cmd.arg(format!("/select,{}", p.display()));
        } else if p.is_dir() {
            cmd.arg(p);
        } else {
            // 目标文件可能已被移除，打开其父目录。
            let parent = p.parent().unwrap_or(p);
            cmd.arg(parent);
        }
        cmd.spawn()
            .map_err(|e| format!("打开资源管理器失败：{e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let target = if p.exists() { p } else { p.parent().unwrap_or(p) };
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| format!("打开目录失败：{e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_args_contain_rpc_session_and_window_flags() {
        let mut cfg = AppConfig::default();
        cfg.download_dir = "D:/Downloads".to_string();
        cfg.max_concurrent_downloads = 7;
        cfg.default_split = 12;
        let args = build_launch_args(
            &cfg,
            Path::new("C:/app/data/session.txt"),
            Path::new("C:/app/data/aria2.log"),
            Path::new("C:/app/data/aria2.conf"),
            45678,
            "secret123",
        );
        let joined: Vec<String> = args.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert!(joined.iter().any(|s| s.starts_with("--conf-path=")));
        assert!(joined.contains(&"--enable-rpc=true".to_string()));
        assert!(joined.contains(&"--rpc-listen-port=45678".to_string()));
        assert!(joined.contains(&"--rpc-secret=secret123".to_string()));
        assert!(joined.contains(&"--rpc-allow-origin-all=true".to_string()));
        assert!(joined.contains(&"--dir=D:/Downloads".to_string()));
        assert!(joined.iter().any(|s| s.starts_with("--input-file=")));
    }

    #[test]
    fn secret_is_24_chars_alphanumeric() {
        let s = generate_secret();
        assert_eq!(s.len(), 24);
        assert!(s.chars().all(|c| c.is_ascii_alphanumeric()));
    }
}
