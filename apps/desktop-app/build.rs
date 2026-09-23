fn main() {
    let target = std::env::var("TARGET").expect("Cargo must set TARGET for the desktop build");
    println!("cargo:rustc-env=WIND_BUILD_TARGET={target}");
    tauri_build::build()
}
