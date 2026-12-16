// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // FFmpeg DLL 与 exe 同级（开发与安装布局一致），走默认 DLL 搜索顺序即可，
    // 无需 SetDllDirectory；构建脚本的 /DELAYLOAD 让它们在首次调用时才解析。
    luffy_workstation_lib::run()
}
