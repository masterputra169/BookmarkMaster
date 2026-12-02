fn main() {
    let icon_path = "../bm-app/assets/icon.ico";
    println!("cargo:rerun-if-changed={icon_path}");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        if std::path::Path::new(icon_path).exists() {
            res.set_icon(icon_path);
        }
        res.set("ProductName", "BookmarkMaster MCP Server");
        res.set(
            "FileDescription",
            "BookmarkMaster — Local Second Brain MCP Server (stdio JSON-RPC 2.0)",
        );
        res.set("LegalCopyright", "MIT License");
        if let Err(err) = res.compile() {
            println!("cargo:warning=winresource skipped: {err}");
        }
    }
}
