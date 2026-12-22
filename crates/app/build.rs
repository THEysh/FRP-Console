fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=../../build/icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("../../build/icon.ico", "1");
        res.set("ProductName", "FRP 控制台");
        res.set("FileDescription", "FRP Console v2 — 原生轻量内网穿透控制台");
        res.set("LegalCopyright", "Copyright (c) FRP-Console");
        if let Err(e) = res.compile() {
            panic!("编译 Windows 图标资源失败: {e}");
        }
    }
}
