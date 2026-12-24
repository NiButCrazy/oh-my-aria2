//! Logo（从 icon.ico 提取内嵌 PNG 帧）与 GitHub 最新版本检查。

use cpui::Bitmap;
use serde_json::Value;
use std::process::Command;
use std::time::Duration;

const ICO_BYTES: &[u8] = include_bytes!("../assets/icon.ico");
const PNG_MAGIC: &[u8; 4] = b"\x89PNG";

/// 从 ICO 文件中提取 PNG 编码的图像帧：优先精确匹配 target_size，否则取最大的一帧。
pub fn extract_ico_png(ico: &[u8], target_size: u32) -> Option<&[u8]> {
    if ico.len() < 6 || ico[0] != 0 || ico[1] != 0 || ico[2] != 1 {
        return None;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut best: Option<(u32, &[u8])> = None;
    for i in 0..count {
        let off = 6 + i * 16;
        if off + 16 > ico.len() {
            break;
        }
        let w = if ico[off] == 0 { 256 } else { u32::from(ico[off]) };
        let size = u32::from_le_bytes([ico[off + 8], ico[off + 9], ico[off + 10], ico[off + 11]]) as usize;
        let offset = u32::from_le_bytes([ico[off + 12], ico[off + 13], ico[off + 14], ico[off + 15]]) as usize;
        if size < 8 || offset.checked_add(size).is_none_or(|end| end > ico.len()) {
            continue;
        }
        let bytes = &ico[offset..offset + size];
        if &bytes[0..4] != PNG_MAGIC {
            continue;
        }
        match best {
            None => best = Some((w, bytes)),
            Some((bw, _)) => {
                let better = if w == target_size {
                    true
                } else if bw == target_size {
                    false
                } else {
                    w > bw
                };
                if better {
                    best = Some((w, bytes));
                }
            }
        }
    }
    best.map(|(_, b)| b)
}

pub fn app_icon_bitmap(size: u32) -> Option<Bitmap> {
    let png = extract_ico_png(ICO_BYTES, size)?;
    Bitmap::from_png(png).ok()
}

/// 从 GitHub 仓库 URL（https/http 或 git@ 形式）解析 (owner, repo)。
pub fn github_owner_repo(repo_url: &str) -> Option<(String, String)> {
    let s = repo_url.trim();
    let rest = if let Some(r) = s.strip_prefix("https://github.com/") {
        r
    } else if let Some(r) = s.strip_prefix("http://github.com/") {
        r
    } else if let Some(r) = s.strip_prefix("git@github.com:") {
        r
    } else {
        return None;
    };
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut parts = rest.split('/');
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim();
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

/// 比较语义化版本号（忽略前导 v，支持 x.y.z 数字段）。
pub fn is_newer_version(current: &str, latest_tag: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .trim_start_matches(['v', 'V'])
            .split('.')
            .map(|seg| {
                seg.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u64>()
                    .unwrap_or(0)
            })
            .collect()
    };
    let cur = parse(current);
    let latest = parse(latest_tag);
    let n = cur.len().max(latest.len()).max(4);
    for i in 0..n {
        let a = cur.get(i).copied().unwrap_or(0);
        let b = latest.get(i).copied().unwrap_or(0);
        if b != a {
            return b > a;
        }
    }
    false
}

pub enum UpdateOutcome {
    UpToDate(String),
    HasNew { version: String, url: String },
}

/// 在线查询 GitHub 最新 Release 并与当前版本比较（调用方放在后台线程执行）。
pub fn fetch_latest_github_release(repo_url: &str) -> Result<UpdateOutcome, String> {
    let (owner, repo) = github_owner_repo(repo_url).ok_or_else(|| "不是有效的 GitHub 仓库地址".to_string())?;
    let api = format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(8))
        .user_agent("oh-my-aria2-update-check")
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client.get(&api).send().map_err(|e| e.to_string())?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("仓库暂无已发布的 Release".to_string());
    }
    let resp = resp.error_for_status().map_err(|e| e.to_string())?;
    let val: Value = resp.json().map_err(|e| e.to_string())?;
    let tag = val.get("tag_name").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if tag.is_empty() {
        return Err("未解析到 Release 版本号".to_string());
    }
    let url = val
        .get("html_url")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}/releases", repo_url.trim_end_matches('/')));
    if is_newer_version(env!("CARGO_PKG_VERSION"), &tag) {
        Ok(UpdateOutcome::HasNew { version: tag, url })
    } else {
        Ok(UpdateOutcome::UpToDate(env!("CARGO_PKG_VERSION").to_string()))
    }
}

/// 用系统默认浏览器打开 http(s) 链接。
pub fn open_external_url(url: &str) -> Result<(), String> {
    let u = url.trim();
    if !(u.starts_with("https://") || u.starts_with("http://")) {
        return Err("仅支持 http/https 链接".to_string());
    }
    Command::new("explorer.exe")
        .arg(u)
        .spawn()
        .map_err(|e| format!("打开浏览器失败：{e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_png_frames_from_logo_ico() {
        let p128 = extract_ico_png(ICO_BYTES, 128).expect("128x128 PNG 帧");
        assert_eq!(&p128[0..4], PNG_MAGIC);
        let p256 = extract_ico_png(ICO_BYTES, 256).expect("256x256 PNG 帧");
        assert!(p256.len() > p128.len());
        assert!(app_icon_bitmap(128).is_some());
    }

    #[test]
    fn parses_github_urls() {
        assert_eq!(github_owner_repo("https://github.com/a/b"), Some(("a".into(), "b".into())));
        assert_eq!(github_owner_repo("https://github.com/a/b.git/"), Some(("a".into(), "b".into())));
        assert_eq!(github_owner_repo("git@github.com:owner/repo.git"), Some(("owner".into(), "repo".into())));
        assert!(github_owner_repo("https://gitee.com/a/b").is_none());
        assert!(github_owner_repo("https://github.com/onlyowner").is_none());
    }

    #[test]
    fn compares_semver_tags() {
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("1.2.0", "v1.10.0"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("0.1.1", "0.1.0"));
    }
}
