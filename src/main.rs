#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use quickpeek::core;
#[cfg(feature = "gpui-preview")]
mod gpui_preview;
mod platform;
mod ui;

#[derive(Debug, Default, PartialEq, Eq)]
struct CliArgs {
    classic: bool,
    preview: bool,
    nav_stdin: bool,
    path: Option<std::path::PathBuf>,
}

fn parse_cli_args(args: &[std::ffi::OsString]) -> CliArgs {
    let mut parsed = CliArgs::default();
    for arg in args {
        if arg == "--classic" {
            parsed.classic = true;
        } else if arg == "--preview" {
            parsed.preview = true;
        } else if arg == "--nav-stdin" {
            parsed.nav_stdin = true;
        } else if !arg.to_string_lossy().starts_with("--") && parsed.path.is_none() {
            parsed.path = Some(std::path::PathBuf::from(arg));
        }
    }
    parsed
}

fn main() {
    // Set before starting threads; XAML WebView2 otherwise writes its profile
    // beside the executable, which may be in a read-only portable directory.
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none() {
        let folder = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("QuickPeek")
            .join("WebView2");
        unsafe {
            std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", folder);
        }
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(feature = "gpui-preview")]
    if args.first().is_some_and(|s| s == "--standby") {
        gpui_preview::standby();
        return;
    }
    if args.first().is_some_and(|s| s == "--archive-member") {
        if let (Some(archive), Some(name)) = (args.get(1), args.get(2)) {
            let _monitor = platform::FocusMonitor::start(false);
            let result =
                quickpeek::archive::member(std::path::Path::new(archive), &name.to_string_lossy())
                    .and_then(|(_directory, path)| ui::run(Some(path), None));
            if let Err(error) = result {
                platform::show_error(&error);
            }
        }
        return;
    }
    let cli = parse_cli_args(&args);
    let nav_list = if cli.nav_stdin {
        platform::read_nav_from_stdin()
    } else {
        None
    };
    #[cfg(feature = "gpui-preview")]
    if !cli.classic && let Some(path) = cli.path.as_ref().filter(|p| gpui_preview::supports(p)) {
        if let Err(error) = gpui_preview::run(core::LaunchContext {
            path: path.clone(),
            nav_list,
        }) {
            platform::show_error(&error);
        }
        return;
    }
    let is_broker = !cli.classic && !cli.preview && !cli.nav_stdin && cli.path.is_none();
    let _monitor = platform::FocusMonitor::start(is_broker);
    let result = if is_broker {
        platform::run_broker()
    } else {
        ui::run(cli.path, nav_list)
    };
    if let Err(error) = result {
        platform::show_error(&error);
    }
    platform::trace("main completed");
}

#[cfg(test)]
mod cli_tests {
    use super::parse_cli_args;
    use std::ffi::OsString;

    #[test]
    fn cli_parser_never_deletes_unrelated_paths_including_legacy_flag_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let unrelated = dir.path().join("do-not-delete.txt");
        let target = dir.path().join("preview.txt");
        std::fs::write(&unrelated, "precious").unwrap();
        std::fs::write(&target, "hello").unwrap();

        let args = vec![
            OsString::from("--nav-list"),
            unrelated.as_os_str().to_os_string(),
            OsString::from("--classic"),
            target.as_os_str().to_os_string(),
        ];
        let parsed = parse_cli_args(&args);
        assert!(parsed.classic);
        assert!(!parsed.nav_stdin);
        assert_eq!(std::fs::read_to_string(&unrelated).unwrap(), "precious");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello");
    }
}
