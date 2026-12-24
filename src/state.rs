use serde::Deserialize;
use std::path::Path;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub gid: String,
    pub status: String,
    #[serde(default)]
    pub total_length: String,
    #[serde(default)]
    pub completed_length: String,
    #[serde(default)]
    pub download_speed: String,
    #[serde(default)]
    pub dir: String,
    #[serde(default)]
    pub error_code: String,
    #[serde(default)]
    pub error_message: String,
    #[serde(default)]
    pub files: Vec<TaskFile>,
    #[serde(default)]
    pub bittorrent: Option<BittorrentMeta>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct TaskFile {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub uris: Vec<FileUri>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FileUri {
    #[serde(default)]
    pub uri: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BittorrentMeta {
    #[serde(default)]
    pub info: Option<BtInfo>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BtInfo {
    #[serde(default)]
    pub name: Option<String>,
}

impl Task {
    pub fn total_bytes(&self) -> u64 {
        self.total_length.parse().unwrap_or(0)
    }

    pub fn completed_bytes(&self) -> u64 {
        self.completed_length.parse().unwrap_or(0)
    }

    pub fn download_bps(&self) -> u64 {
        self.download_speed.parse().unwrap_or(0)
    }

    pub fn progress(&self) -> Option<f64> {
        if self.status == "complete" {
            return Some(1.0);
        }
        let total = self.total_bytes();
        if total == 0 {
            None
        } else {
            Some((self.completed_bytes() as f64 / total as f64).clamp(0.0, 1.0))
        }
    }

    pub fn percent_text(&self) -> String {
        match self.progress() {
            Some(p) => format!("{:.1}%", p * 100.0),
            None => "--".to_string(),
        }
    }

    pub fn name(&self) -> String {
        if let Some(name) = self
            .bittorrent
            .as_ref()
            .and_then(|b| b.info.as_ref())
            .and_then(|i| i.name.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            return name.to_string();
        }
        if let Some(path) = self.files.first().map(|f| f.path.trim()).filter(|p| !p.is_empty()) {
            let name = Path::new(path)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string());
            if !name.is_empty() && !name.starts_with('[') {
                return name;
            }
        }
        // aria2 在刚添加、尚未响应首包时 files[].path 还是空字符串，退回到原始 URL 的最后一段作为文件名。
        if let Some(raw_uri) = self
            .files
            .first()
            .and_then(|f| f.uris.first())
            .map(|u| u.uri.as_str())
        {
            let clean = raw_uri.split(['?', '#']).next().unwrap_or(raw_uri);
            if let Some(seg) = clean.rsplit('/').next().map(str::trim).filter(|s| !s.is_empty() && !s.contains(':')) {
                let decoded = seg.replace("%20", " ");
                if !decoded.is_empty() {
                    return decoded;
                }
            }
        }
        let short: String = self.gid.chars().take(8).collect();
        if self.status == "active" {
            format!("正在获取任务信息… ({short})")
        } else {
            format!("任务 {short}")
        }
    }

    pub fn status_label(&self) -> &'static str {
        match self.status.as_str() {
            "active" => "下载中",
            "paused" => "已暂停",
            "waiting" => "等待中",
            "complete" => "已完成",
            "error" => "出错",
            "removed" => "已移除",
            _ => "未知",
        }
    }

    pub fn folder_path(&self) -> Option<String> {
        if !self.dir.trim().is_empty() {
            return Some(self.dir.clone());
        }
        self.files
            .first()
            .and_then(|f| Path::new(&f.path).parent().map(|p| p.to_string_lossy().into_owned()))
    }

    pub fn source_uris(&self) -> Vec<String> {
        self.files
            .iter()
            .flat_map(|f| f.uris.iter())
            .map(|u| u.uri.trim().to_string())
            .filter(|u| !u.is_empty())
            .collect()
    }

    pub fn suggested_out(&self) -> Option<String> {
        self.files.first().and_then(|f| {
            Path::new(f.path.trim())
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty() && !s.starts_with('['))
        })
    }

    pub fn single_file_path(&self) -> Option<String> {
        if self.files.len() != 1 {
            return None;
        }
        let p = self.files[0].path.trim();
        if p.is_empty() { None } else { Some(p.to_string()) }
    }
}

#[derive(Clone, Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GlobalStat {
    #[serde(default)]
    pub download_speed: String,
    #[serde(default)]
    pub upload_speed: String,
}

impl GlobalStat {
    pub fn download_bps(&self) -> u64 {
        self.download_speed.parse().unwrap_or(0)
    }

    pub fn upload_bps(&self) -> u64 {
        self.upload_speed.parse().unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    Active,
    Waiting,
    Complete,
    Error,
}

impl Filter {
    pub fn matches(self, task: &Task) -> bool {
        if task.status == "removed" {
            return false;
        }
        match self {
            Filter::All => true,
            Filter::Active => task.status == "active",
            Filter::Waiting => task.status == "waiting" || task.status == "paused",
            Filter::Complete => task.status == "complete",
            Filter::Error => task.status == "error",
        }
    }

}

pub fn parse_url_lines(text: &str) -> (Vec<String>, Vec<String>) {
    let mut valid = Vec::new();
    let mut invalid = Vec::new();
    for token in text.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        let ok = lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("ftp://")
            || lower.starts_with("ftps://")
            || lower.starts_with("magnet:?");
        if ok {
            valid.push(token.to_string());
        } else {
            invalid.push(token.to_string());
        }
    }
    (valid, invalid)
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn format_speed(bps: u64) -> String {
    format!("{}/s", format_bytes(bps))
}

pub fn format_eta(task: &Task) -> String {
    if task.status != "active" {
        return "--".to_string();
    }
    let speed = task.download_bps();
    let total = task.total_bytes();
    let done = task.completed_bytes();
    if speed == 0 || total <= done {
        return "计算中…".to_string();
    }
    let secs = (total - done) / speed;
    if secs < 60 {
        format!("剩余 {secs} 秒")
    } else if secs < 3600 {
        format!("剩余 {} 分 {:02} 秒", secs / 60, secs % 60)
    } else if secs < 86400 {
        format!("剩余 {} 小时 {:02} 分", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("剩余 {} 天", secs / 86400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task(status: &str, total: &str, done: &str, speed: &str) -> Task {
        serde_json::from_value(serde_json::json!({
            "gid": "0123456789abcdef",
            "status": status,
            "totalLength": total,
            "completedLength": done,
            "downloadSpeed": speed,
            "dir": "C:/dl",
            "files": [{"path": "C:/dl/demo.zip", "uris": [{"uri": "https://example.com/demo.zip"}]}]
        }))
        .unwrap()
    }

    #[test]
    fn parses_aria2_string_numbers_and_formats() {
        let t = sample_task("active", "1073741824", "536870912", "1048576");
        assert_eq!(t.total_bytes(), 1073741824);
        assert_eq!(t.completed_bytes(), 536870912);
        assert_eq!(t.name(), "demo.zip");
        assert_eq!(t.percent_text(), "50.0%");
        assert_eq!(format_bytes(1073741824), "1.0 GB");
        assert_eq!(format_speed(1048576), "1.0 MB/s");
        assert_eq!(format_eta(&t), "剩余 8 分 32 秒");
    }

    #[test]
    fn unknown_total_returns_indeterminate_progress() {
        let t = sample_task("active", "0", "0", "0");
        assert_eq!(t.progress(), None);
        assert_eq!(t.percent_text(), "--");
        assert_eq!(t.status_label(), "下载中");
    }

    #[test]
    fn filter_and_url_parsing() {
        assert!(Filter::Active.matches(&sample_task("active", "1", "0", "0")));
        assert!(Filter::Waiting.matches(&sample_task("paused", "1", "0", "0")));
        assert!(Filter::Error.matches(&sample_task("error", "1", "0", "0")));
        assert!(!Filter::All.matches(&sample_task("removed", "1", "0", "0")));

        let (ok, bad) = parse_url_lines("https://a.test/1.zip\nmagnet:?xt=urn:btih:abc\nfoo.txt");
        assert_eq!(ok.len(), 2);
        assert_eq!(bad, vec!["foo.txt".to_string()]);
    }
}
