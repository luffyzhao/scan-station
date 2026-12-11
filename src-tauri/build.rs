fn main() {
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    #[cfg(windows)]
    copy_ffmpeg_dlls();
    tauri_build::build()
}

#[cfg(windows)]
fn copy_ffmpeg_dlls() {
    use std::fs;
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
            fs::copy(&source, destination.join(file_name)).unwrap_or_else(|error| {
                panic!("failed to copy {}: {error}", source.display());
            });
        }
    }
}
