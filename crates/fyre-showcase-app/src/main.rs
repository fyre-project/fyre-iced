//! Fyre Native Client for Iced — 16-Route Desktop Showcase Binary (`fyre-iced`).
//!
//! Supported CLI flags:
//!   --route /path  | --route=/path    Start directly on a canonical showcase route
//!   --inspector                       Open the 3-tab syntax-highlighted Source Inspector
//!   --check        | --headless       Run all 16 routes through real Iced view construction & exit
//!   --bench                           Run reproducible performance benchmarks & exit

use std::env;
use std::process::ExitCode;

use fyre_bridge::crane_mock_version;
use fyre_showcase_kit::{
    ShowcaseApp, ShowcaseOptions, run_headless_check, run_release_benchmark,
};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut route_arg: Option<String> = None;
    let mut show_inspector = false;
    let mut check_mode = false;
    let mut bench_mode = false;

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--help" || a == "-h" {
            print_help();
            return ExitCode::SUCCESS;
        } else if a == "--inspector" {
            show_inspector = true;
        } else if a == "--check" || a == "--headless" {
            check_mode = true;
        } else if a == "--bench" {
            bench_mode = true;
        } else if let Some(val) = a.strip_prefix("--route=") {
            route_arg = Some(val.to_owned());
        } else if a == "--route" {
            if let Some(next) = args.get(i + 1) {
                route_arg = Some(next.clone());
                i += 1;
            } else {
                eprintln!("error: --route requires a path argument (e.g., --route /vss)");
                return ExitCode::FAILURE;
            }
        } else {
            eprintln!("error: unknown argument '{a}' (use --help)");
            return ExitCode::FAILURE;
        }
        i += 1;
    }

    if bench_mode {
        let report = run_release_benchmark();
        println!("Fyre Iced Release Benchmark (crane-mock v{}):", crane_mock_version());
        println!("  modifier_cold_parse : {:.2} us", report.modifier_cold_parse_us);
        println!("  modifier_lru_hit    : {:.3} us", report.modifier_lru_hit_us);
        println!("  commit_apply        : {:.2} us", report.commit_apply_us);
        println!("  wire_2000_depth_rt  : {:.2} ms", report.wire_2000_depth_ms);
        println!("  showcase_16_routes  : {:.2} ms", report.showcase_16_routes_ms);
        return ExitCode::SUCCESS;
    }

    if check_mode {
        match run_headless_check(route_arg.as_deref()) {
            Ok(report) => {
                println!(
                    "PASS: {} routes verified ({} nodes rendered, {} intentional resiliency diagnostics, 0 unexpected warnings/errors, crane-mock v{})",
                    report.routes_checked,
                    report.total_nodes_rendered,
                    report.resiliency_diagnostics,
                    crane_mock_version(),
                );
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("FAIL: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    let options = ShowcaseOptions {
        initial_route: route_arg.unwrap_or_else(|| "/counter".to_owned()),
        show_inspector,
    };
    let boot = move || ShowcaseApp::new(options.clone());

    match iced::application(boot, ShowcaseApp::update, ShowcaseApp::view)
        .title(ShowcaseApp::title)
        .theme(ShowcaseApp::theme)
        .subscription(ShowcaseApp::subscription)
        .window_size((1280.0, 820.0))
        .run()
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: failed launching Iced application: {err}");
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!("Fyre Iced Showcase (text/iced+vml · crane-mock v{})", crane_mock_version());
    println!();
    println!("USAGE:");
    println!("  fyre-iced [OPTIONS]");
    println!();
    println!("OPTIONS:");
    println!("  --route <PATH>   Start directly on a canonical route (e.g. /desktop-native, /vss)");
    println!("  --inspector      Open the 3-tab syntax-highlighted Source Inspector drawer");
    println!("  --check          Run all 16 routes headlessly through real Iced view builds");
    println!("  --headless       Alias for --check");
    println!("  --bench          Run reproducible performance benchmarks and exit");
    println!("  -h, --help       Print this help message");
}
