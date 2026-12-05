//! Out-of-process plugin scanner: `peel-clap-scan <file.clap>`, or
//! `peel-clap-scan --vst3 <file.vst3>`.
//!
//! The application starts one of these per plugin file so a plugin that
//! crashes or hangs while loading cannot take the application down. See
//! `peel_host_clap::scan_file_isolated`.

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|a| a == "--vst3") {
        args.next();
        let (Some(path), None) = (args.next(), args.next()) else {
            eprintln!("usage: peel-clap-scan --vst3 <file.vst3>");
            return ExitCode::from(64);
        };
        return peel_host_clap::serve_scan(
            peel_host_vst3::scan_file(Path::new(&path)).map_err(|e| e.to_string()),
        );
    }
    peel_host_clap::run_scan_worker(args)
}
