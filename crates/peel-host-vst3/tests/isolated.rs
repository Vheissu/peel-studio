//! Scanning in the app's child-process helper. Alone in its binary because
//! it sets an environment variable that makes the test plugin crash.

mod fixture;

/// The app's scan helper, built next to the test binaries.
fn helper() -> std::path::PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = std::process::Command::new(cargo);
    cmd.args(["build", "-p", "peel-host-clap", "--bin", "peel-clap-scan"]);
    let exe = std::env::current_exe().unwrap();
    let target = exe.parent().unwrap().parent().unwrap();
    if target.file_name().is_some_and(|n| n == "release") {
        cmd.arg("--release");
    }
    assert!(cmd.status().unwrap().success());
    target.join(format!("peel-clap-scan{}", std::env::consts::EXE_SUFFIX))
}

#[test]
fn the_scan_helper_lists_vst3_files_and_survives_a_crash() {
    let helper = helper();
    let timeout = std::time::Duration::from_secs(20);
    let found: Vec<peel_host_vst3::Vst3PluginInfo> =
        peel_host_clap::scan_file_isolated_as(&helper, &["--vst3"], fixture::bundle(), timeout)
            .expect("scan in a child process");
    assert_eq!(found, fixture::infos());
    // SAFETY: this is the only test in its binary, so nothing else reads
    // the environment meanwhile; the variable is for the child process.
    unsafe { std::env::set_var("PEEL_VST3_TEST_CRASH", "1") };
    let crashed = peel_host_clap::scan_file_isolated_as::<peel_host_vst3::Vst3PluginInfo>(
        &helper,
        &["--vst3"],
        fixture::bundle(),
        timeout,
    );
    unsafe { std::env::remove_var("PEEL_VST3_TEST_CRASH") };
    assert!(
        matches!(
            crashed,
            Err(peel_host_clap::ClapError::ScannerCrashed { .. })
        ),
        "{crashed:?}"
    );
}
