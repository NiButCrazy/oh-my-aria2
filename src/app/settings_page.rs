use super::{appearance_from_code, DownloaderApp};
use crate::aria2_conf::{self, is_valid_size_value, lines_to_trackers, render_aria2_conf, trackers_to_lines};
use crate::config::{rpc_url, AppConfig};
use crate::worker::{ToastKind, WorkerCommand};
use cpui::{FileDialog, IconName, Ui};

#[derive(Clone)]
pub(super) struct SettingsDraft {
    pub cfg: AppConfig,
    /// Tracker 在编辑框中每行一条展示，保存时转为逗号分隔。
    pub trackers_text: String,
}

impl SettingsDraft {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            cfg: cfg.clone(),
            trackers_text: trackers_to_lines(&cfg.bt_tracker),
        }
    }

    pub fn to_config(&self) -> AppConfig {
        let mut cfg = self.cfg.clone();
        cfg.bt_tracker = lines_to_trackers(&self.trackers_text);
        cfg.sanitize();
        cfg
    }

    pub fn is_dirty(&self, current: &AppConfig) -> bool {
        self.cfg != *current || lines_to_trackers(&self.trackers_text) != current.bt_tracker
    }
}

fn switch_row(ui: &mut Ui<'_>, on: &mut bool, title: &str, desc: &str, enabled: bool) {
    ui.row().w_fill().justify_between().items_center().gap(16).px(12).py(9).bg_muted().rounded_lg().children(|ui| {
        ui.column().w_fill().gap(2).children(|ui| {
            ui.text(title.to_string()).text_sm().font_semibold();
            if !desc.is_empty() {
                ui.text(desc.to_string()).text_sm().muted();
            }
        });
        ui.switch(on, "").disabled(!enabled);
    });
}

fn validate_draft(draft: &SettingsDraft) -> Result<(), String> {
    let c = &draft.cfg;
    if c.download_dir.trim().is_empty() {
        return Err("默认下载目录（dir）不能为空。".to_string());
    }
    if c.rpc_secret.trim().is_empty() {
        return Err("RPC 密钥（rpc-secret）不能为空，用于外部工具鉴权。".to_string());
    }
    if c.rpc_port < 1024 {
        return Err("RPC 端口需在 1024～65535 之间。".to_string());
    }
    if !is_valid_size_value(&c.min_split_size, false) {
        return Err("最小分片大小（min-split-size）格式无效：请填 4M、512K 等正整数/带单位值，且不能为 0。".to_string());
    }
    if !is_valid_size_value(&c.max_overall_download_limit, true)
        || !is_valid_size_value(&c.max_overall_upload_limit, true)
    {
        return Err("下载/上传限速格式无效：请填 0（不限速）、500K、5M 等格式。".to_string());
    }
    if !is_valid_size_value(&c.disk_cache, true) {
        return Err("磁盘缓存（disk-cache）格式无效：请填 0（关闭）、16M、32M 等格式。".to_string());
    }
    Ok(())
}

impl DownloaderApp {
    pub(super) fn load_settings_draft(&mut self) {
        self.settings_draft = SettingsDraft::from_config(&self.config);
        self.settings_error = None;
    }

    fn open_settings_import_dialog(&self, ui: &mut Ui<'_>) {
        ui.show_file_dialog(
            "settings_import_conf",
            FileDialog::open_file()
                .title("选择要导入的 aria2.conf")
                .filter("配置文件", &["conf", "txt"]),
        );
    }

    /// 供 handle_file_dialogs 调用：把选中的外部 conf 导入当前草稿（预览后再保存）。
    pub(super) fn import_conf_into_draft(&mut self, path: &std::path::Path) {
        let mut next_cfg = self.settings_draft.to_config();
        match aria2_conf::import_from_file(&mut next_cfg, path) {
            Ok(warnings) => {
                let mut imported = next_cfg;
                imported.sanitize();
                self.settings_draft = SettingsDraft::from_config(&imported);
                if warnings.is_empty() {
                    self.settings_error = None;
                    self.push_toast(
                        "已导入配置草稿",
                        Some(format!("来自 {}，点击“保存并应用”后生效", path.display())),
                        ToastKind::Success,
                    );
                } else {
                    self.settings_error = Some(format!("部分字段未导入：{}", warnings.join("；")));
                }
            }
            Err(e) => self.settings_error = Some(e),
        }
    }

    /// 点击「恢复默认」后弹出的二次确认对话框；只有确认后才重置草稿。
    pub(super) fn render_restore_confirm_dialog(&mut self, ui: &mut Ui<'_>) {
        if !self.confirm_restore_default {
            return;
        }
        ui.dialog("confirm_restore_default").title("恢复默认配置？").children(|ui| {
            ui.text("确定要将所有配置恢复为默认值吗？").line_clamp(2).w_fill();
            ui.text("确认后会立即重置当前页面草稿（保留现有 RPC 密钥，恢复默认 Tracker 与默认主题），覆盖尚未保存的修改；点击「保存并应用」后才会正式写入并生效。")
                .text_sm()
                .muted()
                .line_clamp(6)
                .w_fill();
            ui.row().w_fill().justify_end().gap(8).pt(4).children(|ui| {
                if ui.button("取消").ghost().clicked() {
                    self.confirm_restore_default = false;
                    ui.close_dialog("confirm_restore_default");
                }
                if ui.button("确认恢复").primary().icon(IconName::RotateCcw).clicked() {
                    self.restore_default_draft();
                    self.confirm_restore_default = false;
                    ui.close_dialog("confirm_restore_default");
                }
            });
        });
    }

    /// 恢复出厂默认配置：仅重置当前草稿（保留现有 RPC 密钥避免外部工具失联），保存并应用后才写入磁盘。
    pub(super) fn restore_default_draft(&mut self) {
        let mut defaults = match &self.paths {
            Some(p) => AppConfig::for_paths(&p.exe_dir, &p.data_dir),
            None => AppConfig::default(),
        };
        defaults.rpc_secret = self.settings_draft.cfg.rpc_secret.clone();
        defaults.aria2_conf_imported = true;
        self.settings_draft = SettingsDraft::from_config(&defaults);
        self.settings_error = None;
        self.push_toast(
            "已恢复默认配置草稿",
            Some("核对后点击“保存并应用”生效；点击“放弃更改”可还原".to_string()),
            ToastKind::Info,
        );
    }

    fn apply_settings_from_page(&mut self, ui: &mut Ui<'_>) {
        if let Err(msg) = validate_draft(&self.settings_draft) {
            self.settings_error = Some(msg);
            return;
        }
        let mut cfg = self.settings_draft.to_config();
        cfg.aria2_path = cfg.aria2_path.trim().to_string();
        cfg.download_dir = cfg.download_dir.trim().to_string();
        cfg.rpc_secret = cfg.rpc_secret.trim().to_string();

        if !cfg.aria2_path.is_empty() {
            let exe_dir = self
                .paths
                .as_ref()
                .map(|p| p.exe_dir.as_path())
                .unwrap_or_else(|| std::path::Path::new("."));
            if crate::config::resolve_aria2_binary(&cfg.aria2_path, exe_dir).is_err() {
                self.settings_error = Some(format!(
                    "找不到指定的 aria2c.exe：{}\n请检查路径是否存在，或点击右侧“浏览…”重新选择。",
                    cfg.aria2_path
                ));
                return;
            }
        }

        if let Err(e) = std::fs::create_dir_all(&cfg.download_dir) {
            self.settings_error = Some(format!("无法创建下载目录：{e}"));
            return;
        }

        let saved = match &self.paths {
            Some(p) => p
                .save_config(&cfg)
                .and_then(|()| p.write_aria2_conf(&cfg)),
            None => Err("路径未初始化，无法保存配置".to_string()),
        };
        match saved {
            Ok(()) => {
                ui.set_appearance(appearance_from_code(cfg.theme));
                self.config = cfg.clone();
                self.new_dir = cfg.download_dir.clone();
                self.new_split = cfg.default_split;
                self.settings_draft = SettingsDraft::from_config(&cfg);
                self.settings_error = None;
                self.send_cmd(WorkerCommand::UpdateSettings(cfg));
            }
            Err(e) => self.settings_error = Some(e),
        }
    }

    pub(super) fn render_settings_page(&mut self, ui: &mut Ui<'_>) {
        let dirty = self.settings_draft.is_dirty(&self.config);
        ui.column().w_fill().h_fill().p(20).gap(12).children(|ui| {
            // 页面标题与操作栏（右侧 pr(124) 给悬浮在右上角的窗口控制按钮让位）
            ui.row().w_fill().pr(124).items_center().justify_between().gap(12).drag_window().children(|ui| {
                ui.column().w_fill().gap(3).children(|ui| {
                    ui.row().gap(8).items_center().children(|ui| {
                        ui.text("配置设置").font_bold().text_size(20.0);
                        if dirty {
                            ui.badge("未保存更改").warning();
                        }
                    });
                    ui.text("会话固定在 data/session.txt；保存后仅内核参数需重启生效。")
                        .text_sm()
                        .muted();
                });
                ui.row().gap(8).items_center().children(|ui| {
                    if ui.button("恢复默认").outline().icon(IconName::RotateCcw).clicked() {
                        self.confirm_restore_default = true;
                    }
                    if ui.button("导入 aria2.conf…").outline().icon(IconName::FileOpen).clicked() {
                        self.open_settings_import_dialog(ui);
                    }
                    if ui.button("放弃更改").ghost().disabled(!dirty).clicked() {
                        self.load_settings_draft();
                    }
                    if ui.button("保存并应用").primary().icon(IconName::Check).clicked() {
                        self.apply_settings_from_page(ui);
                    }
                });
            });

            self.render_settings_error_bar(ui);

            ui.tabs(
                &mut self.settings_tab,
                &[
                    (0usize, "软件设置"),
                    (1, "文件与会话"),
                    (2, "速度与缓存"),
                    (3, "远程控制 RPC"),
                    (4, "BitTorrent"),
                    (5, "aria2.conf 预览"),
                ],
            )
            .line();

            ui.scroll().w_fill().h_fill().children(|ui| {
                ui.column().w_fill().gap(12).pt(4).pb(16).children(|ui| {
                    match self.settings_tab {
                        0 => self.settings_tab_app(ui),
                        1 => self.settings_tab_files(ui),
                        2 => self.settings_tab_speed(ui),
                        3 => self.settings_tab_rpc(ui),
                        4 => self.settings_tab_bt(ui),
                        _ => self.settings_tab_preview(ui),
                    }
                });
            });
        });
    }

    fn render_settings_error_bar(&mut self, ui: &mut Ui<'_>) {
        let Some(err) = self.settings_error.clone() else {
            return;
        };
        let danger_color = ui.theme().danger;
        ui.row().style(
            cpui::Style::row().w_fill().p(10).justify_between().items_center().gap(12).border(1.0, danger_color).rounded(8.0),
        ).children(|ui| {
            ui.text(err).text_sm().text_color(danger_color).w_fill();
            if ui.button("关闭").small().ghost().clicked() {
                self.settings_error = None;
            }
        });
    }

    fn settings_tab_app(&mut self, ui: &mut Ui<'_>) {
        ui.card().w_fill().gap(12).children(|ui| {
            ui.text("外观主题").font_bold();
            let theme_opts = [
                (0u8, "跟随系统"),
                (1u8, "浅色"),
                (2u8, "深色"),
            ];
            ui.field("界面颜色模式")
                .description("选择“跟随系统”会自动匹配 Windows 深/浅色模式；点击“保存并应用”后切换主题，不重启下载内核。左下角侧栏图标也可立即切换深浅色")
                .children(|ui| {
                    ui.select(&mut self.settings_draft.cfg.theme, &theme_opts).w_fill();
                });
        });

        ui.card().w_fill().gap(12).children(|ui| {
            ui.text("下载内核").font_bold();
            ui.field("aria2c.exe 路径")
                .description("支持绝对路径或相对路径；点“自动检测”恢复默认查找路径。保存后若路径变化会自动重启内核")
                .children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text_input(&mut self.settings_draft.cfg.aria2_path)
                            .placeholder("自动查找 aria2c.exe，或点击右侧浏览选择");
                        if ui.button("浏览…").outline().clicked() {
                            let cur = self.settings_draft.cfg.aria2_path.trim();
                            let mut fd = FileDialog::open_file()
                                .title("选择 aria2c.exe")
                                .filter("可执行文件", &["exe"]);
                            if !cur.is_empty() {
                                let p = std::path::Path::new(cur);
                                if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                                    fd = fd.directory(parent.to_path_buf());
                                }
                            }
                            ui.show_file_dialog("settings_aria2_bin", fd);
                        }
                        if ui.button("自动检测").outline().clicked() {
                            let exe_dir = self
                                .paths
                                .as_ref()
                                .map(|p| p.exe_dir.clone())
                                .unwrap_or_else(|| std::path::PathBuf::from("."));
                            self.settings_draft.cfg.aria2_path =
                                crate::config::find_default_aria2(&exe_dir);
                        }
                    });
                });
        });

        ui.card().w_fill().gap(12).children(|ui| {
            ui.text("程序行为").font_bold();
            let mut close_to_tray = self.settings_draft.cfg.close_to_tray;
            switch_row(
                ui,
                &mut close_to_tray,
                "关闭时最小化到系统托盘",
                "开启后点关闭按钮或按 Alt+F4 只隐藏窗口，下载任务继续在后台运行；点击托盘图标可唤回，右键菜单“退出程序”才会彻底关闭（保存后立即生效，不重启内核）",
                true,
            );
            self.settings_draft.cfg.close_to_tray = close_to_tray;
        });
    }

    fn settings_tab_files(&mut self, ui: &mut Ui<'_>) {
        ui.card().w_fill().gap(12).children(|ui| {
            ui.text("文件").font_bold();
            ui.field("默认下载目录 (dir)")
                .description("导入的 ${HOME} 会自动展开为真实主目录；新建任务默认使用此目录")
                .children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text_input(&mut self.settings_draft.cfg.download_dir).placeholder("下载保存目录");
                        if ui.button("浏览…").outline().clicked() {
                            let dir = std::path::PathBuf::from(self.settings_draft.cfg.download_dir.clone());
                            ui.show_file_dialog(
                                "settings_dir",
                                FileDialog::open_folder().title("选择默认下载目录").directory(dir),
                            );
                        }
                    });
                });

            let alloc_opts = [
                ("none".to_string(), "none（不预留，立即开始）"),
                ("prealloc".to_string(), "prealloc（预先分配完整空间）"),
                ("trunc".to_string(), "trunc（快速截断扩展）"),
                ("falloc".to_string(), "falloc（fallocate 分配）"),
            ];
            ui.field("磁盘空间预留方式 (file-allocation)")
                .description("硬盘较慢或空间紧张时建议 prealloc 或 none；falloc 在部分 Windows 环境会由内核回退")
                .children(|ui| {
                    ui.select(&mut self.settings_draft.cfg.file_allocation, &alloc_opts).w_fill();
                });

            let mut cont = self.settings_draft.cfg.continue_download;
            switch_row(ui, &mut cont, "断点续传 (continue)", "继续下载未完成的文件，而不是从头开始", true);
            self.settings_draft.cfg.continue_download = cont;
        });

        ui.card().w_fill().gap(12).children(|ui| {
            ui.text("会话").font_bold();
            let session_display = self
                .paths
                .as_ref()
                .map(|p| p.session_file.to_string_lossy().into_owned())
                .unwrap_or_else(|| "data/session.txt".to_string());
            ui.field("会话文件路径 (input-file / save-session)")
                .description("固定保存在运行 exe 同级 data/session.txt；程序每次启动前会自动创建空文件，避免 aria2 无法启动")
                .children(|ui| {
                    let mut readonly = session_display;
                    ui.text_input(&mut readonly).disabled(true);
                });
            ui.field("自动保存会话间隔秒数 (save-session-interval)")
                .children(|ui| {
                    ui.number_input(&mut self.settings_draft.cfg.save_session_interval, 1u32..=3600u32);
                });
        });
    }

    fn settings_tab_speed(&mut self, ui: &mut Ui<'_>) {
        ui.card().w_fill().gap(12).children(|ui| {
            ui.text("并发与分片").font_bold();
            ui.row().w_fill().gap(20).children(|ui| {
                ui.column().w_fill().children(|ui| {
                    ui.field("最大同时下载数 (max-concurrent-downloads)").children(|ui| {
                        ui.number_input(&mut self.settings_draft.cfg.max_concurrent_downloads, 1u32..=64u32);
                    });
                });
                ui.column().w_fill().children(|ui| {
                    ui.field("单服务器最大连接数 (max-connection-per-server)").children(|ui| {
                        ui.number_input(&mut self.settings_draft.cfg.max_connection_per_server, 1u32..=16u32);
                    });
                });
            });
            ui.row().w_fill().gap(20).children(|ui| {
                ui.column().w_fill().children(|ui| {
                    ui.field("单任务分片数 (split)").children(|ui| {
                        ui.number_input(&mut self.settings_draft.cfg.default_split, 1u32..=16u32);
                    });
                });
                ui.column().w_fill().children(|ui| {
                    ui.field("最小分片大小 (min-split-size)")
                        .description("如 1M、4M、16M")
                        .children(|ui| {
                            ui.text_input(&mut self.settings_draft.cfg.min_split_size);
                        });
                });
            });
        });

        ui.card().w_fill().gap(12).children(|ui| {
            ui.text("限速与磁盘缓存").font_bold();
            ui.row().w_fill().gap(20).children(|ui| {
                ui.column().w_fill().children(|ui| {
                    ui.field("全局下载限速 (max-overall-download-limit)")
                        .description("0 不限速；支持 K/M/G，如 5M")
                        .children(|ui| {
                            ui.text_input(&mut self.settings_draft.cfg.max_overall_download_limit);
                        });
                });
                ui.column().w_fill().children(|ui| {
                    ui.field("全局上传限速 (max-overall-upload-limit)")
                        .description("做种/上传速度上限，0 不限速")
                        .children(|ui| {
                            ui.text_input(&mut self.settings_draft.cfg.max_overall_upload_limit);
                        });
                });
            });
            ui.field("磁盘写缓存 (disk-cache)")
                .description("用于合并磁盘写入的内存大小，0 表示关闭缓存，例如 32M")
                .children(|ui| {
                    ui.text_input(&mut self.settings_draft.cfg.disk_cache).w(220);
                });
        });
    }

    fn settings_tab_rpc(&mut self, ui: &mut Ui<'_>) {
        ui.card().w_fill().gap(12).children(|ui| {
            ui.text("JSON-RPC 远程控制").font_bold();
            ui.text("供浏览器插件、AriaNg、Motrix 等外部工具推送任务。左侧及底部状态栏的地址与这里保持一致。")
                .text_sm()
                .muted();

            let mut enable_rpc = true;
            switch_row(ui, &mut enable_rpc, "启用 RPC 服务 (enable-rpc)", "GUI 通过 RPC 控制 aria2 内核，此项必须保持开启", false);

            ui.row().w_fill().gap(20).children(|ui| {
                ui.column().w_fill().children(|ui| {
                    ui.field("RPC 监听端口 (rpc-listen-port)").children(|ui| {
                        ui.number_input(&mut self.settings_draft.cfg.rpc_port, 1024u16..=65535u16);
                    });
                });
                ui.column().w_fill().children(|ui| {
                    ui.field("外部工具 JSON-RPC 地址").children(|ui| {
                        ui.row().w_fill().gap(6).items_center().children(|ui| {
                            let url = rpc_url(self.settings_draft.cfg.rpc_port);
                            ui.text(url.clone()).text_sm().muted().w_fill();
                            if ui.button("复制").outline().small().icon(IconName::Copy).icon_only().tooltip("复制 RPC 地址").clicked() {
                                ui.copy_text(url);
                            }
                        });
                    });
                });
            });

            ui.field("RPC 密钥 (rpc-secret)")
                .description("外部工具在“密钥 / Token / RPC Secret”栏填写此值；程序会自动在参数前加 token:")
                .children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text_input(&mut self.settings_draft.cfg.rpc_secret).placeholder("RPC 密钥");
                        if ui.button("随机生成").outline() .clicked() {
                            self.settings_draft.cfg.rpc_secret = crate::process::generate_secret();
                        }
                        if ui.button("复制密钥").outline() .clicked() {
                            ui.copy_text(self.settings_draft.cfg.rpc_secret.trim().to_string());
                        }
                    });
                });

            let mut cors = self.settings_draft.cfg.rpc_allow_origin_all;
            switch_row(ui, &mut cors, "允许浏览器跨域调用 (rpc-allow-origin-all)", "网页版 AriaNg、浏览器插件推送建议开启；仍受密钥保护", true);
            self.settings_draft.cfg.rpc_allow_origin_all = cors;

            let mut listen_all = self.settings_draft.cfg.rpc_listen_all;
            switch_row(ui, &mut listen_all, "允许局域网访问 (rpc-listen-all)", "默认关闭仅监听本机回环；开启后局域网其他设备也能连接 RPC，请妥善保管密钥", true);
            self.settings_draft.cfg.rpc_listen_all = listen_all;
        });
    }

    fn settings_tab_bt(&mut self, ui: &mut Ui<'_>) {
        ui.card().w_fill().gap(12).children(|ui| {
            ui.text("节点发现与做种").font_bold();
            ui.text("提示：PT 私有种子站通常要求关闭 DHT、PEX 和 LPD，以免违反站点规则。").text_sm().muted();

            let mut dht = self.settings_draft.cfg.enable_dht;
            switch_row(ui, &mut dht, "启用 DHT (enable-dht)", "在没有 Tracker 时也能通过分布式网络找到下载节点", true);
            self.settings_draft.cfg.enable_dht = dht;

            let mut pex = self.settings_draft.cfg.enable_peer_exchange;
            switch_row(ui, &mut pex, "节点交换 (enable-peer-exchange)", "在已连接的节点之间互相交换更多节点信息", true);
            self.settings_draft.cfg.enable_peer_exchange = pex;

            let mut lpd = self.settings_draft.cfg.bt_enable_lpd;
            switch_row(ui, &mut lpd, "本地节点发现 (bt-enable-lpd)", "发现同一局域网内的下载节点，局域网下载可加速", true);
            self.settings_draft.cfg.bt_enable_lpd = lpd;

            ui.field("做种分享率目标 (seed-ratio)")
                .description("做种直到上传/下载分享率达到此值（默认 1.0）")
                .children(|ui| {
                    ui.number_input(&mut self.settings_draft.cfg.seed_ratio, 0.0f64..=100.0f64)
                        .step(0.1)
                        .decimals(2);
                });
        });

        ui.card().w_fill().gap(10).children(|ui| {
            let count = lines_to_trackers(&self.settings_draft.trackers_text)
                .split(',')
                .filter(|s| !s.is_empty())
                .count();
            ui.row().w_fill().justify_between().items_center().children(|ui| {
                ui.text("附加公共 Tracker (bt-tracker)").font_bold();
                ui.badge(format_args!("{count} 个节点"));
            });
            ui.text("每行粘贴一个 Tracker URL（也可直接粘贴逗号分隔列表），保存时自动清理空行并去重。")
                .text_sm()
                .muted();
            ui.text_input(&mut self.settings_draft.trackers_text)
                .multiline(10)
                .placeholder("udp://tracker.example.com:80/announce");
            ui.row().w_fill().items_center().justify_between().gap(8).children(|ui| {
                if ui.button("填入一行一个格式整理").small().ghost().clicked() {
                    self.settings_draft.trackers_text = trackers_to_lines(&self.settings_draft.trackers_text);
                }
                if ui
                    .button("获取")
                    .outline()
                    .tooltip("在浏览器中打开 aria2 Tracker 列表网页")
                    .clicked()
                {
                    if let Err(e) = crate::update::open_external_url("https://aria2.org/zh/trackers/") {
                        self.push_toast("打开 Tracker 网页失败", Some(e), ToastKind::Error);
                    }
                }
            });
        });
    }

    fn settings_tab_preview(&mut self, ui: &mut Ui<'_>) {
        let mut preview_cfg = self.settings_draft.to_config();
        preview_cfg.bt_tracker = lines_to_trackers(&self.settings_draft.trackers_text);
        let session = self
            .paths
            .as_ref()
            .map(|p| p.session_file.clone())
            .unwrap_or_else(|| std::path::PathBuf::from("data/session.txt"));
        let mut text = render_aria2_conf(&preview_cfg, &session);
        // 预览里同步显示当前草稿端口/密钥等，不受 to_config 清洗干扰的注释已保留。
        ui.card().w_fill().gap(10).children(|ui| {
            ui.row().w_fill().justify_between().items_center().children(|ui| {
                ui.text("将写入 data/aria2.conf 的内容").font_bold();
                if ui.button("复制配置文本").outline().small().icon(IconName::Copy).clicked() {
                    ui.copy_text(text.clone());
                }
            });
            ui.text("aria2c 启动时会通过 --conf-path 加载此文件（路径 data/aria2.conf）。此预览为草稿内容，保存后正式生效。")
                .text_sm()
                .muted();
            ui.text_input(&mut text).multiline(24).disabled(true).w_fill();
        });
    }
}
