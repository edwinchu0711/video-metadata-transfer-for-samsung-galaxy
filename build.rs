use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::imageops::FilterType;
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new().with_style("fluent".into()),
    )
    .expect("Slint UI compilation failed");

    println!("cargo:rerun-if-changed=assets/icon.png");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let source = image::open("assets/icon.png").expect("Read app icon");
    let mut frames = Vec::new();
    for size in [16, 24, 32, 40, 48, 64, 96, 128, 256] {
        let image = source
            .resize_exact(size, size, FilterType::Lanczos3)
            .to_rgba8();
        frames.push(
            IcoFrame::as_png(image.as_raw(), size, size, image::ExtendedColorType::Rgba8).unwrap(),
        );
    }
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "windows" {
        return;
    }
    let file = fs::File::create(out.join("app.ico")).unwrap();
    IcoEncoder::new(file).encode_images(&frames).unwrap();
    fs::write(out.join("app.rc"), "1 ICON \"app.ico\"\n").unwrap();
    let status = Command::new(resource_compiler())
        .current_dir(&out)
        .args(["/nologo", "/fo", "app.res", "app.rc"])
        .status()
        .expect("Install Windows SDK or set RC to the path to rc.exe");
    assert!(status.success(), "Windows icon resource compilation failed");
    println!(
        "cargo:rustc-link-arg-bin=samsung-video={}",
        out.join("app.res").display()
    );
}

fn resource_compiler() -> PathBuf {
    if let Some(rc) = env::var_os("RC") {
        return rc.into();
    }
    let root = PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap_or_default())
        .join("Windows Kits")
        .join("10")
        .join("bin");
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|dir| dir.path().join("x64").join("rc.exe"))
        .filter(|path| path.is_file())
        .max()
        .unwrap_or_else(|| "rc.exe".into())
}
