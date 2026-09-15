pub fn configured_workspace(root: &std::path::Path) {
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(
        root.join("config/providers.toml"),
        r#"
config_version = 1
default_instance = "scripted-main"
[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
scenario = "text-basic"
"#,
    )
    .unwrap();
}
