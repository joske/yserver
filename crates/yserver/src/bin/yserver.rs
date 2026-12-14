use std::{env, process::ExitCode};

fn main() -> ExitCode {
    // First, before any thread: it may set the Vulkan driver variable.
    #[cfg(target_os = "macos")]
    let startup = yserver::app_bundle::prepare();
    let mut logger =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    // xorg-integration-tests checks that `-logfile` is writable and reads it;
    // Xorg cannot start without its log either (`LogInit`).
    #[cfg(feature = "xit")]
    if let Some(path) = yserver::launch::parse_args(env::args().skip(1))
        .ok()
        .and_then(|o| o.logfile)
    {
        match std::fs::File::create(&path) {
            Ok(file) => {
                // The logger keeps `file` open for the life of the process.
                #[cfg(unix)]
                yserver::fatal_signal::set_log_fd(std::os::fd::AsRawFd::as_raw_fd(&file));
                logger.target(env_logger::Target::Pipe(Box::new(file)));
            }
            Err(err) => {
                eprintln!("yserver: cannot open log file {}: {err}", path.display());
                return ExitCode::FAILURE;
            }
        }
    }
    logger.init();
    #[cfg(unix)]
    yserver::fatal_signal::install();
    #[cfg(target_os = "macos")]
    startup.log();

    #[cfg(kms)]
    if let Some(result) = yserver::internal_probe::run_reexec_helper_if_requested() {
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                log::error!("yserver internal PRIME probe helper: {error}");
                ExitCode::FAILURE
            }
        };
    }

    let opts = match yserver::launch::parse_args(env::args().skip(1)) {
        Ok(o) => o,
        Err(err) => {
            eprintln!("yserver: {err}");
            eprintln!(
                "usage: yserver [:N | N] [vtN] [-seat NAME] [-auth FILE] \
                 [-displayfd N] [-dpi DPI] [-nolisten PROTO] [-novtswitch] [--headless] [--version]"
            );
            #[cfg(target_os = "macos")]
            eprintln!("       macOS: [--rootless | --rooted] [--geometry WxH] [--scale auto|1|2]");
            #[cfg(windows)]
            eprintln!(
                "       Windows: [--rootless | --rooted] [--geometry WxH] [--scale auto|1|2]"
            );
            return ExitCode::FAILURE;
        }
    };

    // Started from Finder, nobody can pass `:N`; the saved settings apply
    // under argv.
    #[cfg(target_os = "macos")]
    let opts = yserver::launch::apply_settings(
        yserver::launch::LaunchOptions {
            pick_free_display: startup.bundle.is_some(),
            from_bundle: startup.bundle.is_some(),
            argv_overrides: yserver::launch::has_argv_overrides(&opts),
            ..opts
        },
        &yserver::stored_settings(),
    );

    // Every Windows launch is the app's: the saved settings apply under
    // argv, so a launch without `--rooted` is rootless by default.
    #[cfg(windows)]
    let opts = yserver::launch::apply_settings(
        yserver::launch::LaunchOptions {
            from_bundle: true,
            argv_overrides: yserver::launch::has_argv_overrides(&opts),
            ..opts
        },
        &yserver::stored_settings(),
    );

    if opts.show_version {
        println!("{}", yserver::version::line());
        return ExitCode::SUCCESS;
    }

    match yserver::run(opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            log::error!("yserver: {err}");
            ExitCode::FAILURE
        }
    }
}
