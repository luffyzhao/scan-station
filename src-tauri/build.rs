fn main() {
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    // 图标是打包资源，必须纳入变更监控。否则改完 icons/ 后 tauri-build
    // 会复用 OUT_DIR 里缓存的图标资源，exe 内嵌的仍是旧图标，任务栏不更新。
    println!("cargo:rerun-if-changed=icons");
    #[cfg(windows)]
    copy_ffmpeg_dlls();
    delay_load_ffmpeg_dlls();
    linux_ffmpeg_rpath();
    tauri_build::build()
}

/// Linux 下 ffmpeg-sys-next 只输出链接期的 `-L`，不写 rpath。
/// BtbN 的 .so 放在 .vendor/ffmpeg/lib，不在 ld.so 默认搜索路径，
/// 编译能过但启动即报 `libavcodec.so.62: cannot open shared object file`。
/// 给最终二进制补 rpath，让 target/debug 与 cargo run 直接可运行。
fn linux_ffmpeg_rpath() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    let Ok(ffmpeg_dir) = std::env::var("FFMPEG_DIR") else {
        return;
    };
    let lib_dir = std::path::Path::new(&ffmpeg_dir).join("lib");
    let Ok(absolute) = std::fs::canonicalize(&lib_dir) else {
        return;
    };
    // 默认生成 DT_RUNPATH，只对直接依赖生效；libavcodec 再依赖 libswresample
    // 时就找不到。--disable-new-dtags 改成 DT_RPATH，沿依赖链向下传递。
    println!("cargo:rustc-link-arg=-Wl,--disable-new-dtags");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", absolute.display());
}

/// 安装布局把 FFmpeg 运行库放在 exe 同级目录（见 tauri.conf.json
/// bundle.resources 映射），与开发环境一致，走默认 DLL 搜索顺序。
/// 这些 DLL 改为延迟加载，进程启动时不会立即解析，避免"找不到 DLL"失败。
/// 仅 Windows MSVC 工具链生效（Android 交叉编译走其他目标，不受影响）。
fn delay_load_ffmpeg_dlls() {
    let is_windows_msvc = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !is_windows_msvc {
        return;
    }
    // 与 .vendor/ffmpeg 的 DLL 版本保持同步；版本号变更时此处一并更新。
    const FFMPEG_DLLS: [&str; 7] = [
        "avcodec-62",
        "avdevice-62",
        "avfilter-11",
        "avformat-62",
        "avutil-60",
        "swresample-6",
        "swscale-9",
    ];
    for dll in FFMPEG_DLLS {
        println!("cargo:rustc-link-arg=/DELAYLOAD:{dll}.dll");
    }
    println!("cargo:rustc-link-lib=delayimp");
}

#[cfg(windows)]
fn copy_ffmpeg_dlls() {
    use std::fs;
    use std::io::ErrorKind;
    use std::path::PathBuf;

    let Ok(ffmpeg_dir) = std::env::var("FFMPEG_DIR") else {
        return;
    };
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is required"));
    let profile = std::env::var("PROFILE").expect("PROFILE is required");
    let profile_dir = out_dir
        .ancestors()
        .find(|path| path.file_name().and_then(|name| name.to_str()) == Some(profile.as_str()))
        .expect("failed to locate Cargo profile directory");
    let bin_dir = PathBuf::from(ffmpeg_dir).join("bin");
    let deps_dir = profile_dir.join("deps");
    fs::create_dir_all(&deps_dir).expect("failed to create target deps directory");

    let mut destinations = vec![profile_dir.to_path_buf(), deps_dir, out_dir.clone()];
    // Tauri 的测试二进制可能位于本 crate 任一指纹目录的 out 下。
    if let Some(package_build_dir) = out_dir.parent().and_then(|path| path.parent()) {
        for entry in fs::read_dir(package_build_dir).expect("failed to read crate build directory")
        {
            let candidate = entry
                .expect("failed to read crate build entry")
                .path()
                .join("out");
            if candidate.is_dir() && !destinations.contains(&candidate) {
                destinations.push(candidate);
            }
        }
    }

    for entry in fs::read_dir(&bin_dir).expect("failed to read FFmpeg bin directory") {
        let source = entry.expect("failed to read FFmpeg DLL entry").path();
        if source.extension().and_then(|value| value.to_str()) != Some("dll") {
            continue;
        }
        let file_name = source
            .file_name()
            .expect("FFmpeg DLL must have a file name");
        for destination in &destinations {
            let target = destination.join(file_name);
            if let Err(error) = fs::copy(&source, &target) {
                // 应用正在运行时 target/debug 里的 DLL 会被占用（Windows os error 32）。
                // 旧 DLL 通常就是同一份，跳过即可；其它错误仍按构建失败处理。
                if error.kind() == ErrorKind::PermissionDenied || error.raw_os_error() == Some(32) {
                    eprintln!(
                        "DLL 被占用，跳过复制 {} -> {}",
                        source.display(),
                        target.display()
                    );
                    continue;
                }
                panic!("failed to copy {}: {error}", source.display());
            }
        }
    }
}
