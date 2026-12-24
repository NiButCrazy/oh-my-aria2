use crate::config::{home_dir, AppConfig};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// 解析 .conf 文本：忽略空行与 # / ; 注释，按第一个 = 切分键值。
pub fn parse_pairs(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            if !key.is_empty() {
                map.insert(key.to_string(), v.trim().to_string());
            }
        }
    }
    map
}

/// 把 `${HOME}`（以及开头的 `~/`）展开为实际主目录路径。
pub fn expand_home_value(raw: &str, home: &Path) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    let home_str = home.to_string_lossy().replace('/', std::path::MAIN_SEPARATOR_STR);
    let replaced = if let Some(rest) = trimmed.strip_prefix("${HOME}") {
        format!("{home_str}{}", normalize_seps(rest))
    } else if trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        format!("{home_str}{}", normalize_seps(&trimmed[1..]))
    } else {
        trimmed.to_string()
    };
    normalize_seps(replaced.trim()).trim().to_string()
}

fn normalize_seps(s: &str) -> String {
    if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s.to_string()
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

/// 校验 aria2 容量/限速写法：如 0、1048576、512K、4M、1.5M、2G（不区分大小写）。
pub fn is_valid_size_value(raw: &str, allow_zero: bool) -> bool {
    let s = raw.trim().to_ascii_uppercase();
    if s.is_empty() {
        return false;
    }
    let num_part = if let Some(stripped) = s.strip_suffix("KB") {
        stripped
    } else if let Some(stripped) = s.strip_suffix("MB") {
        stripped
    } else if let Some(stripped) = s.strip_suffix("GB") {
        stripped
    } else if let Some(stripped) = s.strip_suffix('K') {
        stripped
    } else if let Some(stripped) = s.strip_suffix('M') {
        stripped
    } else if let Some(stripped) = s.strip_suffix('G') {
        stripped
    } else {
        s.as_str()
    };
    if num_part.is_empty() {
        return false;
    }
    let Ok(n) = num_part.parse::<f64>() else {
        return false;
    };
    if !n.is_finite() || n < 0.0 {
        return false;
    }
    if !allow_zero && n == 0.0 {
        return false;
    }
    // 不允许 1.2.3 这类通过 parse 的边界，以及科学计数法让 aria2 无法识别。
    s.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'K' | 'M' | 'G' | 'B'))
}

/// 把外部 aria2.conf 的值应用到配置；input-file/save-session 固定保留在 data/session.txt。
pub fn apply_aria2_conf(cfg: &mut AppConfig, text: &str, home: &Path) -> Vec<String> {
    let map = parse_pairs(text);
    let mut warnings = Vec::new();
    let get_u32 = |key: &str, out: &mut Vec<String>| map.get(key).and_then(|v| match v.parse::<u32>() {
        Ok(n) => Some(n),
        Err(_) => {
            out.push(format!("忽略无效数值 {key}={v}"));
            None
        }
    });

    if let Some(v) = map.get("dir") {
        let expanded = expand_home_value(v, home);
        if !expanded.is_empty() {
            cfg.download_dir = expanded;
        }
    }
    if let Some(v) = map.get("continue").and_then(|s| parse_bool(s)) {
        cfg.continue_download = v;
    }
    if let Some(v) = map.get("file-allocation") {
        cfg.file_allocation = v.trim().to_string();
    }
    if let Some(n) = get_u32("save-session-interval", &mut warnings) {
        cfg.save_session_interval = n;
    }
    if let Some(n) = get_u32("max-concurrent-downloads", &mut warnings) {
        cfg.max_concurrent_downloads = n;
    }
    if let Some(n) = get_u32("max-connection-per-server", &mut warnings) {
        cfg.max_connection_per_server = n;
    }
    if let Some(n) = get_u32("split", &mut warnings) {
        cfg.default_split = n;
    }
    if let Some(v) = map.get("min-split-size") {
        cfg.min_split_size = v.clone();
    }
    if let Some(v) = map.get("max-overall-download-limit") {
        cfg.max_overall_download_limit = v.clone();
    }
    if let Some(v) = map.get("max-overall-upload-limit") {
        cfg.max_overall_upload_limit = v.clone();
    }
    if let Some(v) = map.get("disk-cache") {
        cfg.disk_cache = v.clone();
    }
    // enable-rpc 固定为 true（GUI 管理依赖 RPC），在 sanitize 中处理。
    if let Some(v) = map.get("rpc-secret") {
        if !v.trim().is_empty() {
            cfg.rpc_secret = v.trim().to_string();
        }
    }
    if let Some(v) = map.get("rpc-allow-origin-all").and_then(|s| parse_bool(s)) {
        cfg.rpc_allow_origin_all = v;
    }
    if let Some(v) = map.get("rpc-listen-all").and_then(|s| parse_bool(s)) {
        cfg.rpc_listen_all = v;
    }
    if let Some(v) = map.get("rpc-listen-port").and_then(|s| s.parse::<u32>().ok()) {
        if (1024..=65535).contains(&v) {
            cfg.rpc_port = v as u16;
        } else {
            warnings.push(format!("忽略超出范围的 RPC 端口 {v}"));
        }
    }
    if let Some(v) = map.get("enable-dht").and_then(|s| parse_bool(s)) {
        cfg.enable_dht = v;
    }
    if let Some(v) = map.get("enable-peer-exchange").and_then(|s| parse_bool(s)) {
        cfg.enable_peer_exchange = v;
    }
    if let Some(v) = map.get("bt-enable-lpd").and_then(|s| parse_bool(s)) {
        cfg.bt_enable_lpd = v;
    }
    if let Some(v) = map.get("seed-ratio").and_then(|s| s.parse::<f64>().ok()) {
        cfg.seed_ratio = v;
    }
    if let Some(v) = map.get("bt-tracker") {
        cfg.bt_tracker = lines_to_trackers(v);
    }

    cfg.sanitize();
    warnings
}

/// 生成标准 .conf 文件（带中文注释）；会话路径固定指向 session_file。
pub fn render_aria2_conf(cfg: &AppConfig, session_file: &Path) -> String {
    let session = session_file.to_string_lossy().replace('\\', "/");
    let dir = cfg.download_dir.replace('\\', "/");
    let tracker = lines_to_trackers(&cfg.bt_tracker);
    format!(
        "# aria2.conf - 由 Oh My Aria2 自动生成（修改设置页或手动编辑 config.json）\n\
         # 会话文件固定保存在 data 目录下：{session}\n\
         \n\
         # ── 文件 ──\n\
         dir={dir}\n\
         continue={}\n\
         file-allocation={}\n\
         \n\
         # ── 会话 ──\n\
         input-file={session}\n\
         save-session={session}\n\
         save-session-interval={}\n\
         \n\
         # ── 速度 ──\n\
         max-concurrent-downloads={}\n\
         max-connection-per-server={}\n\
         split={}\n\
         min-split-size={}\n\
         max-overall-download-limit={}\n\
         max-overall-upload-limit={}\n\
         disk-cache={}\n\
         \n\
         # ── 远程控制 (JSON-RPC) ──\n\
         enable-rpc=true\n\
         rpc-secret={}\n\
         rpc-allow-origin-all={}\n\
         rpc-listen-all={}\n\
         rpc-listen-port={}\n\
         \n\
         # ── BitTorrent ──\n\
         enable-dht={}\n\
         enable-peer-exchange={}\n\
         bt-enable-lpd={}\n\
         seed-ratio={}\n\
         bt-tracker={}\n",
        cfg.continue_download,
        cfg.file_allocation,
        cfg.save_session_interval,
        cfg.max_concurrent_downloads,
        cfg.max_connection_per_server,
        cfg.default_split,
        cfg.min_split_size.trim(),
        cfg.max_overall_download_limit.trim(),
        cfg.max_overall_upload_limit.trim(),
        cfg.disk_cache.trim(),
        cfg.rpc_secret.trim(),
        cfg.rpc_allow_origin_all,
        cfg.rpc_listen_all,
        cfg.rpc_port,
        cfg.enable_dht,
        cfg.enable_peer_exchange,
        cfg.bt_enable_lpd,
        cfg.seed_ratio,
        tracker,
    )
}

pub fn ensure_session_file(session_file: &Path) -> Result<(), String> {
    if let Some(parent) = session_file.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建会话目录失败：{e}"))?;
    }
    if !session_file.exists() {
        fs::write(session_file, b"").map_err(|e| format!("创建会话文件失败：{e}"))?;
    }
    Ok(())
}

pub fn trackers_to_lines(trackers: &str) -> String {
    trackers
        .split(|c: char| c == ',' || c == '\n' || c == '\r')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn lines_to_trackers(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for item in text.split(|c: char| c == ',' || c == '\n' || c == '\r') {
        let t = item.trim();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out.join(",")
}

/// 从指定 conf 文件导入到给定 config；返回非致命警告。
pub fn import_from_file(cfg: &mut AppConfig, path: &Path) -> Result<Vec<String>, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    let home = home_dir();
    let warnings = apply_aria2_conf(cfg, &text, &home);
    cfg.aria2_conf_imported = true;
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppPaths;
    use std::path::PathBuf;

    #[test]
    fn parses_real_user_conf_and_roundtrips() {
        let text = include_str!("../aria2.conf");
        let mut cfg = AppConfig::default();
        let home = PathBuf::from(r"C:\Users\tester");
        let warnings = apply_aria2_conf(&mut cfg, text, &home);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(cfg.download_dir, r"C:\Users\tester\Downloads");
        assert!(cfg.continue_download);
        assert_eq!(cfg.file_allocation, "falloc");
        assert_eq!(cfg.save_session_interval, 60);
        assert_eq!(cfg.max_concurrent_downloads, 5);
        assert_eq!(cfg.max_connection_per_server, 16);
        assert_eq!(cfg.default_split, 16);
        assert_eq!(cfg.min_split_size, "4M");
        assert_eq!(cfg.disk_cache, "32M");
        assert_eq!(cfg.rpc_secret, "Rg68Otos0Uqaiqd99RdnR4No");
        assert_eq!(cfg.rpc_port, 6800);
        assert!(cfg.rpc_allow_origin_all);
        assert!(!cfg.rpc_listen_all);
        assert!(cfg.enable_dht && cfg.enable_peer_exchange && cfg.bt_enable_lpd);
        assert!((cfg.seed_ratio - 1.0).abs() < f64::EPSILON);
        assert_eq!(cfg.bt_tracker.split(',').count(), 20);

        // 会话路径被替换为 data/session.txt，dir 用真实展开路径。
        let session = Path::new(r"D:\app\data\session.txt");
        let rendered = render_aria2_conf(&cfg, session);
        assert!(rendered.contains("dir=C:/Users/tester/Downloads"));
        assert!(rendered.contains("input-file=D:/app/data/session.txt"));
        assert!(rendered.contains("save-session=D:/app/data/session.txt"));
        assert!(!rendered.contains("${HOME}"));

        let mut reparsed = AppConfig::default();
        apply_aria2_conf(&mut reparsed, &rendered, &home);
        assert_eq!(reparsed, cfg);
    }

    #[test]
    fn size_and_tracker_validation() {
        assert!(is_valid_size_value("0", true));
        assert!(!is_valid_size_value("0", false));
        assert!(is_valid_size_value("4M", false));
        assert!(is_valid_size_value("1.5M", true));
        assert!(is_valid_size_value("512k", true));
        assert!(!is_valid_size_value("4MB/s", true));
        assert!(!is_valid_size_value("-5M", true));
        assert!(!is_valid_size_value("", true));

        assert_eq!(
            trackers_to_lines("udp://a:80/x, udp://b:80/y"),
            "udp://a:80/x\nudp://b:80/y"
        );
        assert_eq!(
            lines_to_trackers("udp://a:80/x\nudp://b:80/y\nudp://a:80/x\n"),
            "udp://a:80/x,udp://b:80/y"
        );
    }

    #[test]
    fn paths_record_aria2_conf_in_data() {
        let p = AppPaths::from_exe_dir(PathBuf::from(r"C:\app"));
        assert_eq!(p.aria2_conf_file, PathBuf::from(r"C:\app\data\aria2.conf"));
    }
}
