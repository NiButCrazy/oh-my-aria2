use crate::state::{GlobalStat, Task};
use reqwest::blocking::Client;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct AddUriSpec {
    pub urls: Vec<String>,
    pub dir: String,
    pub out: Option<String>,
    pub split: u32,
}

pub struct PollData {
    pub download_bps: u64,
    pub upload_bps: u64,
    pub tasks: Vec<Task>,
}

pub fn build_add_uri_options(dir: &str, out: Option<&str>, split: u32, is_magnet: bool) -> Value {
    let mut map = Map::new();
    if !dir.trim().is_empty() {
        map.insert("dir".to_string(), Value::String(dir.trim().to_string()));
    }
    let n = split.clamp(1, 16).to_string();
    map.insert("split".to_string(), Value::String(n.clone()));
    map.insert("max-connection-per-server".to_string(), Value::String(n));
    map.insert("continue".to_string(), Value::String("true".to_string()));
    if !is_magnet {
        if let Some(name) = out.map(str::trim).filter(|s| !s.is_empty()) {
            map.insert("out".to_string(), Value::String(name.to_string()));
        }
    }
    Value::Object(map)
}

fn extract_rpc_value(item: &Value) -> Result<Value, String> {
    if let Some(err) = item.get("error") {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("未知 RPC 错误");
        return Err(format!("{msg}（代码 {code}）"));
    }
    Ok(item.get("result").cloned().unwrap_or(Value::Null))
}

pub struct RpcClient {
    client: Client,
    endpoint: String,
    secret: String,
    next_id: u64,
}

impl RpcClient {
    pub fn new(port: u16, secret: &str, timeout: Duration) -> Result<Self, String> {
        let client = Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_millis(1500))
            .timeout(timeout)
            .pool_max_idle_per_host(4)
            .user_agent("oh-my-aria2-gui")
            .build()
            .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))?;
        Ok(Self {
            client,
            endpoint: format!("http://127.0.0.1:{port}/jsonrpc"),
            secret: secret.to_string(),
            next_id: 1,
        })
    }

    fn token_params(&self, extra: Vec<Value>) -> Vec<Value> {
        let mut all = Vec::with_capacity(extra.len() + 1);
        all.push(Value::String(format!("token:{}", self.secret)));
        all.extend(extra);
        all
    }

    fn post(&self, body: &Value) -> Result<Value, String> {
        let resp = self
            .client
            .post(&self.endpoint)
            .json(body)
            .send()
            .map_err(|e| format!("连接 aria2 RPC 失败：{e}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .map_err(|e| format!("读取 aria2 RPC 响应失败：{e}"))?;
        if !status.is_success() {
            let short: String = text.chars().take(200).collect();
            return Err(format!("aria2 RPC HTTP {status}：{short}"));
        }
        serde_json::from_str(&text).map_err(|e| format!("解析 aria2 RPC 响应失败：{e}"))
    }

    pub fn call_value(&mut self, method: &str, params: Vec<Value>) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": self.token_params(params),
        });
        let resp = self.post(&body)?;
        extract_rpc_value(&resp)
    }

    /// 批量请求；外层 Err 表示整批网络/HTTP 失败，内层 Result 与请求顺序一一对应。
    pub fn call_batch_values(
        &mut self,
        calls: &[(String, Vec<Value>)],
    ) -> Result<Vec<Result<Value, String>>, String> {
        if calls.is_empty() {
            return Ok(Vec::new());
        }
        let start_id = self.next_id;
        self.next_id = self
            .next_id
            .wrapping_add(calls.len() as u64)
            .max(1);
        let body: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(i, (method, params))| {
                json!({
                    "jsonrpc": "2.0",
                    "id": start_id.wrapping_add(i as u64),
                    "method": method,
                    "params": self.token_params(params.clone()),
                })
            })
            .collect();
        let resp = self.post(&Value::Array(body))?;
        let arr = resp
            .as_array()
            .ok_or_else(|| "aria2 批量 RPC 响应不是数组".to_string())?;
        let mut by_id: HashMap<u64, &Value> = HashMap::with_capacity(arr.len());
        for item in arr {
            if let Some(id) = item.get("id").and_then(Value::as_u64) {
                by_id.insert(id, item);
            }
        }
        Ok((0..calls.len())
            .map(|i| {
                let id = start_id.wrapping_add(i as u64);
                by_id
                    .get(&id)
                    .ok_or_else(|| "批量 RPC 响应缺少对应任务".to_string())
                    .and_then(|item| extract_rpc_value(item))
            })
            .collect())
    }

    pub fn get_version(&mut self) -> Result<String, String> {
        let v = self.call_value("aria2.getVersion", Vec::new())?;
        Ok(v.get("version")
            .and_then(Value::as_str)
            .unwrap_or("未知版本")
            .to_string())
    }

    pub fn add_uris(&mut self, specs: &[AddUriSpec]) -> Vec<Result<String, String>> {
        let calls: Vec<(String, Vec<Value>)> = specs
            .iter()
            .map(|s| {
                let opts = build_add_uri_options(
                    &s.dir,
                    s.out.as_deref(),
                    s.split,
                    s.urls.first().is_some_and(|u| u.starts_with("magnet:")),
                );
                (
                    "aria2.addUri".to_string(),
                    vec![json!(s.urls), opts],
                )
            })
            .collect();
        match self.call_batch_values(&calls) {
            Ok(results) => results
                .into_iter()
                .map(|r| r.and_then(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "addUri 返回格式异常".to_string())
                }))
                .collect(),
            Err(e) => specs.iter().map(|_| Err(e.clone())).collect(),
        }
    }

    pub fn simple_cmd(&mut self, method: &str, gid: Option<&str>) -> Result<(), String> {
        let params = gid.map(|g| vec![Value::String(g.to_string())]).unwrap_or_default();
        self.call_value(method, params)?;
        Ok(())
    }

    pub fn pause(&mut self, gid: &str) -> Result<(), String> {
        self.simple_cmd("aria2.pause", Some(gid))
    }

    pub fn unpause(&mut self, gid: &str) -> Result<(), String> {
        self.simple_cmd("aria2.unpause", Some(gid))
    }

    pub fn pause_all(&mut self) -> Result<(), String> {
        self.simple_cmd("aria2.pauseAll", None)
    }

    pub fn unpause_all(&mut self) -> Result<(), String> {
        self.simple_cmd("aria2.unpauseAll", None)
    }

    pub fn save_session(&mut self) -> Result<(), String> {
        self.simple_cmd("aria2.saveSession", None)
    }

    pub fn force_remove(&mut self, gid: &str) -> Result<(), String> {
        self.simple_cmd("aria2.forceRemove", Some(gid))
    }

    pub fn remove_download_result(&mut self, gid: &str) -> Result<(), String> {
        self.simple_cmd("aria2.removeDownloadResult", Some(gid))
    }

    pub fn change_global_option(&mut self, options: Value) -> Result<(), String> {
        self.call_value("aria2.changeGlobalOption", vec![options])?;
        Ok(())
    }

    pub fn tell_status(&mut self, gid: &str) -> Result<Task, String> {
        let v = self.call_value("aria2.tellStatus", vec![Value::String(gid.to_string())])?;
        serde_json::from_value(v).map_err(|e| format!("解析任务详情失败：{e}"))
    }

    pub fn shutdown(&mut self, force: bool) -> Result<(), String> {
        let method = if force { "aria2.forceShutdown" } else { "aria2.shutdown" };
        self.simple_cmd(method, None)
    }

    pub fn poll_snapshot(&mut self) -> Result<PollData, String> {
        let calls = vec![
            ("aria2.getGlobalStat".to_string(), Vec::new()),
            ("aria2.tellActive".to_string(), Vec::new()),
            ("aria2.tellWaiting".to_string(), vec![json!(0), json!(1000)]),
            ("aria2.tellStopped".to_string(), vec![json!(0), json!(1000)]),
        ];
        let mut results = self.call_batch_values(&calls)?.into_iter();
        let global_val = results
            .next()
            .ok_or_else(|| "批量响应缺少全局状态".to_string())?
            .map_err(|e| format!("获取全局状态失败：{e}"))?;
        let global: GlobalStat = serde_json::from_value(global_val)
            .map_err(|e| format!("解析全局速度失败：{e}"))?;

        let mut tasks = Vec::new();
        let mut seen = HashSet::new();
        for label in ["活动任务", "等待任务", "已停止任务"] {
            let value = results
                .next()
                .ok_or_else(|| format!("批量响应缺少{label}"))?
                .map_err(|e| format!("获取{label}失败：{e}"))?;
            let part: Vec<Task> = serde_json::from_value(value)
                .map_err(|e| format!("解析{label}失败：{e}"))?;
            for t in part {
                if t.status != "removed" && seen.insert(t.gid.clone()) {
                    tasks.push(t);
                }
            }
        }
        Ok(PollData {
            download_bps: global.download_bps(),
            upload_bps: global.upload_bps(),
            tasks,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnet_does_not_set_out_and_options_are_strings() {
        let v = build_add_uri_options("C:/dl", Some("a.zip"), 8, true);
        assert!(v.get("out").is_none());
        assert_eq!(v["split"], "8");
        assert_eq!(v["max-connection-per-server"], "8");

        let v2 = build_add_uri_options("C:/dl", Some("a.zip"), 4, false);
        assert_eq!(v2["out"], "a.zip");
        assert_eq!(v2["dir"], "C:/dl");
    }

    #[test]
    fn parses_rpc_error_message() {
        let v = serde_json::json!({"code": 1, "message": "Unauthorized"});
        let err = extract_rpc_value(&serde_json::json!({"error": v})).unwrap_err();
        assert!(err.contains("Unauthorized"));
    }
}
