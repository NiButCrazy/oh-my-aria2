use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

fn default_max_concurrent() -> u32 {
    5
}

fn default_split() -> u32 {
    16
}

fn default_max_conn() -> u32 {
    16
}

fn default_save_session_interval() -> u32 {
    60
}

fn default_true() -> bool {
    true
}

fn default_continue() -> bool {
    true
}

fn default_file_allocation() -> String {
    "prealloc".to_string()
}

fn default_min_split_size() -> String {
    "4M".to_string()
}

fn default_disk_cache() -> String {
    "32M".to_string()
}

fn default_limit_zero() -> String {
    "0".to_string()
}

fn default_seed_ratio() -> f64 {
    1.0
}

fn default_rpc_port() -> u16 {
    6800
}

fn default_rpc_secret() -> String {
    crate::process::generate_secret()
}

pub fn rpc_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/jsonrpc")
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub aria2_path: String,
    /// 0 = 跟随系统，1 = 浅色，2 = 深色
    pub theme: u8,
    /// 标记是否已经从外部模板 aria2.conf 完成过首次导入。
    pub aria2_conf_imported: bool,

    // ── 文件 ──
    /// 对应 aria2 的 dir
    pub download_dir: String,
    pub continue_download: bool,
    pub file_allocation: String,

    // ── 会话（路径固定为 data/session.txt）──
    pub save_session_interval: u32,

    // ── 速度 ──
    pub max_concurrent_downloads: u32,
    pub max_connection_per_server: u32,
    /// 对应 aria2 的 split
    pub default_split: u32,
    pub min_split_size: String,
    pub max_overall_download_limit: String,
    pub max_overall_upload_limit: String,
    pub disk_cache: String,

    // ── 远程控制 RPC ──
    pub enable_rpc: bool,
    pub rpc_port: u16,
    pub rpc_secret: String,
    pub rpc_allow_origin_all: bool,
    pub rpc_listen_all: bool,

    // ── BitTorrent ──
    pub enable_dht: bool,
    pub enable_peer_exchange: bool,
    pub bt_enable_lpd: bool,
    pub seed_ratio: f64,
    /// 逗号分隔的 Tracker 列表
    pub bt_tracker: String,

    // ── 程序行为（不影响 aria2 内核）──
    /// 关闭窗口时最小化到系统托盘而不是退出程序（默认 false）。
    pub close_to_tray: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        let exe_dir = current_exe_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self::for_paths(&exe_dir, &exe_dir.join("data"))
    }
}

impl AppConfig {
    pub fn for_paths(exe_dir: &Path, data_dir: &Path) -> Self {
        Self {
            aria2_path: find_default_aria2(exe_dir),
            theme: 0,
            aria2_conf_imported: false,
            download_dir: data_dir.join("downloads").to_string_lossy().into_owned(),
            continue_download: default_continue(),
            file_allocation: default_file_allocation(),
            save_session_interval: default_save_session_interval(),
            max_concurrent_downloads: default_max_concurrent(),
            max_connection_per_server: default_max_conn(),
            default_split: default_split(),
            min_split_size: default_min_split_size(),
            max_overall_download_limit: default_limit_zero(),
            max_overall_upload_limit: default_limit_zero(),
            disk_cache: default_disk_cache(),
            enable_rpc: true,
            rpc_port: default_rpc_port(),
            rpc_secret: default_rpc_secret(),
            rpc_allow_origin_all: default_true(),
            rpc_listen_all: false,
            enable_dht: default_true(),
            enable_peer_exchange: default_true(),
            bt_enable_lpd: default_true(),
            seed_ratio: default_seed_ratio(),
            bt_tracker: default_bt_trackers(exe_dir),
            close_to_tray: false,
        }
    }

    pub fn sanitize(&mut self) {
        self.max_concurrent_downloads = self.max_concurrent_downloads.clamp(1, 64);
        self.max_connection_per_server = self.max_connection_per_server.clamp(1, 16);
        self.default_split = self.default_split.clamp(1, 16);
        self.save_session_interval = self.save_session_interval.clamp(1, 3600);
        if self.theme > 2 {
            self.theme = 0;
        }
        if !matches!(
            self.file_allocation.as_str(),
            "none" | "prealloc" | "trunc" | "falloc"
        ) {
            self.file_allocation = default_file_allocation();
        }
        if !crate::aria2_conf::is_valid_size_value(&self.min_split_size, false) {
            self.min_split_size = default_min_split_size();
        }
        if !crate::aria2_conf::is_valid_size_value(&self.max_overall_download_limit, true) {
            self.max_overall_download_limit = default_limit_zero();
        }
        if !crate::aria2_conf::is_valid_size_value(&self.max_overall_upload_limit, true) {
            self.max_overall_upload_limit = default_limit_zero();
        }
        if !crate::aria2_conf::is_valid_size_value(&self.disk_cache, true) {
            self.disk_cache = default_disk_cache();
        }
        if !self.seed_ratio.is_finite() || self.seed_ratio < 0.0 {
            self.seed_ratio = default_seed_ratio();
        }
        // GUI 自身依赖 JSON-RPC 管理任务，必须保持开启。
        self.enable_rpc = true;
        if self.rpc_port < 1024 {
            self.rpc_port = default_rpc_port();
        }
        if self.rpc_secret.trim().is_empty() {
            self.rpc_secret = default_rpc_secret();
        }
        self.rpc_secret = self.rpc_secret.trim().to_string();
        if self.download_dir.trim().is_empty() {
            self.download_dir = ".".to_string();
        }
        self.bt_tracker = crate::aria2_conf::lines_to_trackers(&self.bt_tracker);
    }
}

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub exe_dir: PathBuf,
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub aria2_conf_file: PathBuf,
    pub session_file: PathBuf,
    pub log_file: PathBuf,
}

impl AppPaths {
    pub fn from_current_exe() -> Result<Self, String> {
        let exe = std::env::current_exe()
            .map_err(|e| format!("无法获取当前程序路径：{e}"))?;
        let exe_dir = exe
            .parent()
            .ok_or_else(|| "当前程序路径没有父目录".to_string())?
            .to_path_buf();
        Ok(Self::from_exe_dir(exe_dir))
    }

    pub fn from_exe_dir(exe_dir: PathBuf) -> Self {
        let data_dir = exe_dir.join("data");
        Self {
            config_file: data_dir.join("config.json"),
            aria2_conf_file: data_dir.join("aria2.conf"),
            session_file: data_dir.join("session.txt"),
            log_file: data_dir.join("aria2.log"),
            exe_dir,
            data_dir,
        }
    }

    /// 创建 data 目录并验证可写；失败时给出明确中文提示。
    pub fn ensure_writable(&self) -> Result<(), String> {
        fs::create_dir_all(&self.data_dir).map_err(|e| {
            format!(
                "无法创建数据目录 {}：{e}\n请检查程序所在目录权限，或将程序移到可写目录运行。",
                self.data_dir.display()
            )
        })?;
        let probe = self.data_dir.join(".write_probe");
        fs::write(&probe, b"ok").map_err(|e| {
            format!(
                "数据目录 {} 不可写：{e}\n请检查目录权限，或将程序移到可写目录运行。",
                self.data_dir.display()
            )
        })?;
        let _ = fs::remove_file(&probe);
        Ok(())
    }

    pub fn load_config(&self) -> (AppConfig, Option<String>) {
        let default_cfg = || AppConfig::for_paths(&self.exe_dir, &self.data_dir);
        match fs::read_to_string(&self.config_file) {
            Ok(text) => match serde_json::from_str::<AppConfig>(&text) {
                Ok(mut cfg) => {
                    cfg.sanitize();
                    (cfg, None)
                }
                Err(e) => {
                    let mut cfg = default_cfg();
                    cfg.sanitize();
                    (
                        cfg.clone(),
                        Some(format!(
                            "配置文件解析失败（{e}），已使用默认设置。原文件：{}",
                            self.config_file.display()
                        )),
                    )
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let mut cfg = default_cfg();
                cfg.sanitize();
                (cfg, None)
            }
            Err(e) => (
                default_cfg(),
                Some(format!("读取配置失败：{e}，已临时使用默认设置。")),
            ),
        }
    }

    pub fn save_config(&self, cfg: &AppConfig) -> Result<(), String> {
        self.ensure_writable()?;
        let text = serde_json::to_string_pretty(cfg)
            .map_err(|e| format!("序列化配置失败：{e}"))?;
        fs::write(&self.config_file, text).map_err(|e| {
            format!(
                "保存配置到 {} 失败：{e}",
                self.config_file.display()
            )
        })
    }

    /// 同步生成 data/aria2.conf，供 aria2c 通过 --conf-path 加载。
    pub fn write_aria2_conf(&self, cfg: &AppConfig) -> Result<(), String> {
        self.ensure_writable()?;
        crate::aria2_conf::ensure_session_file(&self.session_file)?;
        let content = crate::aria2_conf::render_aria2_conf(cfg, &self.session_file);
        fs::write(&self.aria2_conf_file, content).map_err(|e| {
            format!(
                "写入 aria2 配置文件 {} 失败：{e}",
                self.aria2_conf_file.display()
            )
        })
    }
}

pub fn current_exe_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "无法定位程序目录".to_string())
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 查找外部模板 aria2.conf：exe 同级、向上最多两级（兼容 target/release）、当前工作目录。
pub fn find_template_conf(exe_dir: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    candidates.push(exe_dir.join("aria2.conf"));
    if let Some(p1) = exe_dir.parent() {
        candidates.push(p1.join("aria2.conf"));
        if let Some(p2) = p1.parent() {
            candidates.push(p2.join("aria2.conf"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("aria2.conf"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// 依次检查：exe 同级、上级、上上级目录、当前工作目录，最后回落到 PATH 中的 aria2c.exe。
pub fn find_default_aria2(exe_dir: &Path) -> String {
    let mut cur = Some(exe_dir);
    for _ in 0..3 {
        if let Some(dir) = cur {
            let candidate = dir.join("aria2c.exe");
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
            cur = dir.parent();
        } else {
            break;
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let candidate = cwd.join("aria2c.exe");
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    "aria2c.exe".to_string()
}

/// 默认 Tracker 列表：优先取查找到的模板 aria2.conf 中的 bt-tracker，
/// 找不到模板时使用内置的项目默认列表（根目录 aria2.conf 编译期内嵌）。
pub fn default_bt_trackers(exe_dir: &Path) -> String {
    let from_template = find_template_conf(exe_dir)
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| crate::aria2_conf::parse_pairs(&text).get("bt-tracker").cloned())
        .map(|v| crate::aria2_conf::lines_to_trackers(&v))
        .filter(|s| !s.is_empty());
    if let Some(list) = from_template {
        return list;
    }
    crate::aria2_conf::parse_pairs(include_str!("../aria2.conf"))
        .get("bt-tracker")
        .map(|v| crate::aria2_conf::lines_to_trackers(v))
        .unwrap_or_default()
}

/// 解析配置中的 aria2c 路径；支持绝对路径、相对路径和 PATH 命令名。
pub fn resolve_aria2_binary(configured: &str, exe_dir: &Path) -> Result<PathBuf, String> {
    let trimmed = configured.trim();
    let candidate = if trimmed.is_empty() { "aria2c.exe" } else { trimmed };
    let path = PathBuf::from(candidate);
    let has_sep = candidate.contains('\\') || candidate.contains('/');
    if path.is_absolute() || has_sep {
        if path.is_file() {
            return Ok(path);
        }
        let relative = exe_dir.join(&path);
        if relative.is_file() {
            return Ok(relative);
        }
        return Err(format!("找不到 aria2c 程序：{candidate}"));
    }
    let next_to_exe = exe_dir.join(candidate);
    if next_to_exe.is_file() {
        return Ok(next_to_exe);
    }
    if let Ok(cwd) = std::env::current_dir() {
        let in_cwd = cwd.join(candidate);
        if in_cwd.is_file() {
            return Ok(in_cwd);
        }
    }
    Ok(PathBuf::from(candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_live_under_exe_data_dir() {
        let base = PathBuf::from(r"C:\Apps\oh-my-aria2");
        let paths = AppPaths::from_exe_dir(base.clone());
        assert_eq!(paths.data_dir, base.join("data"));
        assert_eq!(paths.config_file, base.join("data").join("config.json"));
        assert_eq!(paths.aria2_conf_file, base.join("data").join("aria2.conf"));
        assert_eq!(paths.session_file, base.join("data").join("session.txt"));
        let cfg = AppConfig::for_paths(&base, &paths.data_dir);
        assert!(cfg.download_dir.starts_with(&paths.data_dir.to_string_lossy().to_string()));
    }

    #[test]
    fn config_sanitize_clamps_ranges() {
        let mut cfg = AppConfig::default();
        cfg.max_concurrent_downloads = 0;
        cfg.default_split = 999;
        cfg.theme = 99;
        cfg.rpc_port = 80;
        cfg.rpc_secret = "  ".to_string();
        cfg.file_allocation = "bogus".to_string();
        cfg.min_split_size = "abc".to_string();
        cfg.enable_rpc = false;
        cfg.sanitize();
        assert_eq!(cfg.max_concurrent_downloads, 1);
        assert_eq!(cfg.default_split, 16);
        assert_eq!(cfg.theme, 0);
        assert_eq!(cfg.rpc_port, 6800);
        assert_eq!(cfg.rpc_secret.len(), 24);
        assert_eq!(cfg.file_allocation, "prealloc");
        assert_eq!(cfg.min_split_size, "4M");
        assert!(cfg.enable_rpc);
    }

    #[test]
    fn rpc_defaults_and_url_are_stable() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.rpc_port, 6800);
        assert!(cfg.rpc_allow_origin_all);
        assert_eq!(cfg.rpc_secret.len(), 24);
        assert_eq!(rpc_url(6800), "http://127.0.0.1:6800/jsonrpc");
    }

    #[test]
    fn default_bt_trackers_record_template_defaults() {
        // 不存在的目录不会命中模板目录时，内置回落列表依然是 20 条默认 Tracker。
        let nonexistent = PathBuf::from(r"Z:\oma\path\that\does\not\exist");
        let fallback = default_bt_trackers(&nonexistent);
        assert_eq!(fallback.split(',').count(), 20);
        let cfg = AppConfig::for_paths(&nonexistent, &nonexistent.join("data"));
        assert!(!cfg.bt_tracker.is_empty());
    }

    #[test]
    fn custom_aria2_path_resolves_file_and_rejects_missing() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("oma-resolve-bin-{nonce}"));
        let sub = base.join("custom-core");
        fs::create_dir_all(&sub).unwrap();
        let custom_bin = sub.join("aria2c-renamed.exe");
        fs::write(&custom_bin, b"stub").unwrap();

        // 绝对路径、相对路径均可解析到真实文件；不存在的绝对/带分隔符路径返回错误。
        let resolved = resolve_aria2_binary(&custom_bin.to_string_lossy(), &base).unwrap();
        assert_eq!(resolved, custom_bin);
        let rel = resolve_aria2_binary("custom-core/aria2c-renamed.exe", &base).unwrap();
        assert_eq!(rel, custom_bin);
        let missing = base.join("custom-core\\missing.exe");
        assert!(resolve_aria2_binary(&missing.to_string_lossy(), &base).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_config_without_rpc_fields_fills_defaults_and_persists() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("oma-rpc-cfg-{nonce}"));
        let paths = AppPaths::from_exe_dir(tmp.clone());
        paths.ensure_writable().unwrap();
        fs::write(
            &paths.config_file,
            r#"{"download_dir":"D:\\dl","theme":1}"#,
        )
        .unwrap();
        let (cfg, warn) = paths.load_config();
        assert!(warn.is_none());
        assert_eq!(cfg.rpc_port, 6800);
        assert!(cfg.rpc_allow_origin_all);
        assert_eq!(cfg.rpc_secret.len(), 24);
        assert_eq!(paths.save_config(&cfg), Ok(()));
        paths.write_aria2_conf(&cfg).unwrap();
        assert!(paths.aria2_conf_file.is_file());
        assert!(paths.session_file.is_file());
        let (reloaded, _) = paths.load_config();
        assert_eq!(reloaded.rpc_port, 6800);
        assert_eq!(reloaded.rpc_secret, cfg.rpc_secret);
        let _ = fs::remove_dir_all(tmp);
    }
}
