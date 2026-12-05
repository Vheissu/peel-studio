//! Builds the `peel-vst3-test-plugin` library and wraps it in a `.vst3`
//! bundle in a temporary folder.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use peel_host_vst3::{Vst3PluginInfo, scan_file};

pub const SR: f32 = 48_000.0;
pub const BLOCK: usize = 512;

/// The bundle, built once per test binary.
pub fn bundle() -> &'static Path {
    static BUNDLE: OnceLock<PathBuf> = OnceLock::new();
    BUNDLE.get_or_init(build)
}

fn build() -> PathBuf {
    let exe = std::env::current_exe().expect("test executable path");
    let profile = exe
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .expect("profile directory")
        .to_string();
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.args([
        "build",
        "-p",
        "peel-vst3-test-plugin",
        "--message-format=json",
    ])
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .stdout(Stdio::piped())
    .stderr(Stdio::inherit());
    match profile.as_str() {
        "debug" => {}
        "release" => {
            cmd.arg("--release");
        }
        other => {
            cmd.args(["--profile", other]);
        }
    }
    let output = cmd.output().expect("run cargo build for the test plugin");
    assert!(
        output.status.success(),
        "building peel-vst3-test-plugin failed"
    );
    let library = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|m| {
            m["reason"] == "compiler-artifact" && m["target"]["name"] == "peel_vst3_test_plugin"
        })
        .flat_map(|m| {
            m["filenames"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f.as_str().map(PathBuf::from))
                .collect::<Vec<_>>()
        })
        .find(|p| {
            p.extension()
                .is_some_and(|e| e == "dylib" || e == "so" || e == "dll")
        })
        .expect("the test plugin library");
    let root = temp_dir("bundle").join("Peel Test.vst3");
    let contents = root.join("Contents");
    let dest = if cfg!(target_os = "macos") {
        contents.join("MacOS").join("Peel Test")
    } else if cfg!(target_os = "windows") {
        contents.join("x86_64-win").join("Peel Test.vst3")
    } else {
        contents.join("x86_64-linux").join("Peel Test.so")
    };
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::copy(&library, &dest).unwrap();
    root
}

/// A fresh folder under the system temp folder.
pub fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peel-vst3-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn infos() -> &'static [Vst3PluginInfo] {
    static INFOS: OnceLock<Vec<Vst3PluginInfo>> = OnceLock::new();
    INFOS.get_or_init(|| scan_file(bundle()).expect("scan the test plugin"))
}

pub fn info(name: &str) -> &'static Vst3PluginInfo {
    infos()
        .iter()
        .find(|p| p.name == name)
        .expect("a test plugin")
}
