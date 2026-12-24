#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod aria2_conf;
mod config;
mod process;
mod rpc;
mod state;
mod worker;

use app::{window_options, DownloaderApp};

fn main() -> Result<(), cpui::Error> {
    let initial_theme = match config::AppPaths::from_current_exe() {
        Ok(paths) => paths.load_config().0.theme,
        Err(_) => 0,
    };
    cpui::run(window_options(initial_theme), DownloaderApp::new())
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
