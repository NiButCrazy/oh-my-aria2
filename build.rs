fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=icon.rc");
    #[cfg(windows)]
    {
        // 将 assets/icon.ico 嵌入 exe 的 PE 资源段（资源管理器/快捷方式图标）。
        // 若本机没有可用的 rc.exe / llvm-rc.exe / windres，不中断编译，仅保留运行时窗口图标。
        if let Err(e) = embed_resource::compile("icon.rc", embed_resource::NONE).manifest_optional() {
            println!("cargo:warning=嵌入 exe 文件图标失败（不影响运行时图标）：{e:?}");
        }
    }
}
