#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod aria2_conf;
mod config;
mod process;
mod rpc;
mod state;
mod update;
mod worker;

use app::{window_options, DownloaderApp};
use cpui_desktop::{Acquired, SingleInstance};

fn main() -> Result<(), cpui::Error> {
    // 官方桌面集成：在任何窗口打开前先占用单实例；已有实例在运行时把本次启动交给它并直接退出。
    let (instance, instance_error) = match SingleInstance::acquire(app::APP_INSTANCE_ID) {
        Ok(Acquired::Held(instance)) => (Some(instance), None),
        Ok(Acquired::Forwarded) => return Ok(()),
        // 无法确认是否有实例（例如已有实例以管理员身份运行）时按官方建议继续运行并提示。
        Err(error) => (
            None,
            Some(format!("系统未能确认是否已有实例运行（{error}），本次将继续启动。")),
        ),
    };

    let initial_theme = match config::AppPaths::from_current_exe() {
        Ok(paths) => paths.load_config().0.theme,
        Err(_) => 0,
    };
    cpui::run(
        window_options(initial_theme),
        DownloaderApp::new(instance, instance_error),
    )
}

#[cfg(test)]
mod tests {
    use crate::app::validate_new_task;

    #[test]
    fn validates_new_download_form() {
        assert!(validate_new_task("", "D:/dl").is_err());
        assert!(validate_new_task("https://a.test/a.zip", "").is_err());
        assert!(validate_new_task("not-a-url", "D:/dl").is_err());
        let urls = validate_new_task("https://a.test/1\nhttps://b.test/2", "D:/dl").unwrap();
        assert_eq!(urls.len(), 2);
    }
}
