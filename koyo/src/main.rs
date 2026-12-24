#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use app::KoyoApp;
use gpui_kit::component::input::ShowCompletions;
use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::*;
use std::fs::{self, File, OpenOptions};
use std::path::Path;
use std::sync::Arc;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

actions!(
    koyo,
    [
        ApplyTableChanges,
        CloseTab,
        CompleteFilter,
        DeleteLine,
        DuplicateLine,
        FitDiagram,
        FocusErdSearch,
        FormatQuery,
        MoveLineDown,
        MoveLineUp,
        MoveTabLeft,
        MoveTabRight,
        NewConnection,
        NewTab,
        NextTab,
        NextTablePage,
        OpenSettings,
        PreviousTab,
        PreviousTablePage,
        RefreshTable,
        RunQuery,
        ToggleAi,
        ToggleComment,
        ToggleSidebar,
        ZoomDiagramIn,
        ZoomDiagramOut,
        QuickOpen
    ]
);

fn ensure_config_directory(directory: &Path) -> Result<(), String> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) if !metadata.is_dir() => {
            return Err("The Koyo config path is not a directory.".into());
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            builder.mode(0o700);
            builder
                .create(directory)
                .map_err(|error| format!("Could not create the Koyo config directory: {error}"))?;
        }
        Err(error) => {
            return Err(format!(
                "Could not inspect the Koyo config directory: {error}"
            ));
        }
    }

    #[cfg(unix)]
    {
        let directory_file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(directory)
            .map_err(|error| format!("Could not open the Koyo config directory: {error}"))?;
        let metadata = directory_file
            .metadata()
            .map_err(|error| format!("Could not inspect the Koyo config directory: {error}"))?;
        if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } {
            return Err("The Koyo config directory is not owned by this user.".into());
        }
        directory_file
            .set_permissions(fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("Could not secure the Koyo config directory: {error}"))?;
    }

    Ok(())
}

fn acquire_instance_lock() -> Result<File, String> {
    let directory = koyo_core::storage::default_config_dir();
    ensure_config_directory(&directory)?;
    let path = directory.join("koyo.lock");
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(&path)
        .map_err(|error| format!("Could not open the Koyo lock file: {error}"))?;
    #[cfg(unix)]
    {
        let metadata = file
            .metadata()
            .map_err(|error| format!("Could not inspect the Koyo lock file: {error}"))?;
        if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
            return Err("The Koyo lock file is not owned by this user.".into());
        }
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("Could not secure the Koyo lock file: {error}"))?;
    }
    file.try_lock()
        .map_err(|_| "Koyo is already running in another window.".to_string())?;
    Ok(file)
}

fn main() {
    let config_directory = koyo_core::storage::default_config_dir();
    if let Err(error) = ensure_config_directory(&config_directory) {
        rfd::MessageDialog::new()
            .set_title(app::NAME)
            .set_description(error)
            .show();
        return;
    }
    // Acquire the single-instance lock before initializing logging so a second
    // instance cannot rotate or write to the active instance's log file.
    let _instance_lock = match acquire_instance_lock() {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("Could not acquire the {} instance lock: {error}", app::NAME);
            rfd::MessageDialog::new()
                .set_title(app::NAME)
                .set_description(error)
                .show();
            return;
        }
    };
    if let Err(error) = app::init_logging() {
        eprintln!("Could not initialize {} logging: {error}", app::NAME);
        rfd::MessageDialog::new()
            .set_title(app::NAME)
            .set_description(format!(
                "Could not initialize {} logging: {error}",
                app::NAME
            ))
            .show();
    }
    app::ensure_crypto_provider();
    app::install_panic_hook();
    log::info!(
        "{} {} starting on {} {}",
        app::NAME,
        app::VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(app::runtime_worker_threads())
        .enable_all()
        .build()
    {
        Ok(runtime) => Arc::new(runtime),
        Err(error) => {
            let message = format!("Could not create the database runtime: {error}");
            log::error!("{message}");
            rfd::MessageDialog::new()
                .set_title(app::NAME)
                .set_description(message)
                .show();
            return;
        }
    };

    #[cfg(target_os = "linux")]
    {
        // GPUI lays out large table views recursively. Run the event loop on a
        // dedicated thread so that work does not hit the 8 MiB main stack.
        let ui_runtime = runtime.clone();
        match std::thread::Builder::new()
            .name("koyo-ui".into())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || run_ui(ui_runtime))
        {
            Ok(handle) => {
                let _ = handle.join();
            }
            Err(error) => log::error!("could not start the UI thread: {error}"),
        }
    }
    #[cfg(not(target_os = "linux"))]
    run_ui(runtime);
}

fn run_ui(runtime: Arc<tokio::runtime::Runtime>) {
    // Keep the runtime alive while the window tree is torn down. Dropping the
    // last reference blocks the UI thread until every spawn_blocking task
    // (SQLite/Oracle work) finishes, leaving a windowless koyo.exe running.
    let _runtime_guard = runtime.clone();
    gpui_kit::application()
        .with_assets(app::KoyoAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::tooltip::TooltipDefaults::new()
                .with_show_delay(std::time::Duration::from_millis(120))
                // Short enough that a tooltip leaves with the pointer, long
                // enough to switch between adjacent triggers without delay.
                .with_grace_period(std::time::Duration::from_millis(150))
                .install(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            // Non-Koyo editor overrides; all `koyo::*` bindings are applied
            // from `SHORTCUTS` by `KoyoApp::apply_shortcut_bindings`.
            cx.bind_keys([
                // The SQL editor handles Tab in its capture listener so a
                // completion accept cannot also insert indentation.
                KeyBinding::new("tab", NoAction {}, Some("Input && mode == editor")),
                KeyBinding::new(
                    "ctrl-space",
                    ShowCompletions,
                    Some("Input && mode == editor"),
                ),
            ]);
            // Capture handles Ctrl+Backspace so trailing whitespace can be
            // removed without also deleting the word before it.
            #[cfg(not(target_os = "macos"))]
            cx.bind_keys([KeyBinding::new(
                "ctrl-backspace",
                NoAction {},
                Some("Input && mode == editor"),
            )]);

            let bounds = Bounds::centered(None, size(px(1440.0), px(960.0)), cx);
            let mut options = TitleBar::window_options();
            options.window_bounds = Some(WindowBounds::Windowed(bounds));
            options.window_decorations = Some(WindowDecorations::Client);
            options.app_id = Some(app::APP_ID.into());
            options.icon = image::load_from_memory(include_bytes!("../assets/koyo.png"))
                .ok()
                .map(|icon| Arc::new(icon.to_rgba8()));
            let mut titlebar = TitleBar::title_bar_options();
            titlebar.title = Some(app::NAME.into());
            options.titlebar = Some(titlebar);
            let open_task = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| KoyoApp::new(window, cx, runtime))
            });
            cx.spawn(async move |_| {
                if let Err(error) = open_task.await {
                    let message = format!("Could not open the {} window: {error}", app::NAME);
                    log::error!("{message}");
                    rfd::MessageDialog::new()
                        .set_title(app::NAME)
                        .set_description(message)
                        .show();
                }
            })
            .detach();
        });
    app::exit_process("exiting");
}
