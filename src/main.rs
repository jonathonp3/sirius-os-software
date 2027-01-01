mod appimages;
mod backend;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use backend::{AppImage, Deployment, FlatpakApp, FlatpakUpdate, Inventory, UpdateCheck};

const APP_ID: &str = "org.siriusos.Castor";
const APP_NAME: &str = "Castor";

const PAGE_IDS: [&str; 5] = ["updates", "installed", "flatpaks", "appimages", "image"];
const PAGE_TITLES: [&str; 5] = ["Updates", "Installed", "Flatpaks", "AppImages", "Image"];
const PAGE_ICONS: [&str; 5] = [
    "software-update-available-symbolic",
    "package-x-generic-symbolic",
    "application-x-addon-symbolic",
    "application-x-executable-symbolic",
    "drive-harddisk-symbolic",
];
const HELPER_DBUS_NAME: &str = "org.siriusos.Castor.Helper";
const HELPER_DBUS_PATH: &str = "/org/siriusos/Castor/Helper";
const HELPER_DBUS_INTERFACE: &str = "org.siriusos.Castor.Helper1";
const HELPER_DBUS_SERVICE_FILE: &str =
    "/usr/share/dbus-1/system-services/org.siriusos.Castor.Helper.service";
const LOGIN1_DBUS_NAME: &str = "org.freedesktop.login1";
const LOGIN1_DBUS_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_DBUS_INTERFACE: &str = "org.freedesktop.login1.Manager";
const POLICY_VALUES: [&str; 4] = ["none", "check", "stage", "apply"];
const POLICY_LABELS: [&str; 4] = [
    "Off",
    "Check for updates only",
    "Download and stage",
    "Download, stage, and reboot",
];

thread_local! {
    static CURRENT_UI: RefCell<Option<Rc<Ui>>> = const { RefCell::new(None) };
    static PENDING_APPIMAGE_FILES: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    static THEME_OVERLAY_PROVIDER: RefCell<Option<gtk::CssProvider>> =
        const { RefCell::new(None) };
    static THEME_MATCHING_INSTALLED: Cell<bool> = const { Cell::new(false) };
}

struct BundledTheme {
    name: &'static str,
    light: Option<&'static str>,
    dark: &'static str,
}

const BUNDLED_THEMES: &[BundledTheme] = &[
    BundledTheme {
        name: "Sweet",
        light: Some(include_str!("../themes/libadwaita/Sweet/light.css")),
        dark: include_str!("../themes/libadwaita/Sweet/dark.css"),
    },
    BundledTheme {
        name: "Sweet-Ambar",
        light: Some(include_str!("../themes/libadwaita/Sweet-Ambar/light.css")),
        dark: include_str!("../themes/libadwaita/Sweet-Ambar/dark.css"),
    },
    BundledTheme {
        name: "Sweet-Ambar-Blue",
        light: Some(include_str!(
            "../themes/libadwaita/Sweet-Ambar-Blue/light.css"
        )),
        dark: include_str!("../themes/libadwaita/Sweet-Ambar-Blue/dark.css"),
    },
    BundledTheme {
        name: "Sweet-Ambar-Blue-Dark",
        light: None,
        dark: include_str!("../themes/libadwaita/Sweet-Ambar-Blue-Dark/dark.css"),
    },
    BundledTheme {
        name: "Sweet-Dark",
        light: None,
        dark: include_str!("../themes/libadwaita/Sweet-Dark/dark.css"),
    },
    BundledTheme {
        name: "Sweet-mars",
        light: None,
        dark: include_str!("../themes/libadwaita/Sweet-mars/dark.css"),
    },
    BundledTheme {
        name: "Space-dark",
        light: Some(include_str!("../themes/libadwaita/Space-dark/light.css")),
        dark: include_str!("../themes/libadwaita/Space-dark/dark.css"),
    },
];

fn theme_overlay_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        glib::user_data_dir().join("themes"),
        glib::home_dir().join(".themes"),
    ];
    dirs.extend(
        glib::system_data_dirs()
            .into_iter()
            .map(|directory| directory.join("themes")),
    );
    dirs
}

fn safe_theme_name(theme_name: &str) -> bool {
    !theme_name.is_empty() && theme_name != "." && theme_name != ".." && !theme_name.contains('/')
}

fn find_theme_directory_overlay_in(
    theme_dirs: &[PathBuf],
    theme_name: &str,
    dark: bool,
) -> Option<PathBuf> {
    if !safe_theme_name(theme_name) {
        return None;
    }
    let preferred = if dark { "dark.css" } else { "light.css" };
    let fallback = if dark { "light.css" } else { "dark.css" };
    for theme_root in theme_dirs {
        let overlay_dir = theme_root.join(theme_name).join("libadwaita");
        for filename in [preferred, fallback] {
            let path = overlay_dir.join(filename);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn bundled_theme(theme_name: &str, dark: bool) -> Option<&'static str> {
    let theme = BUNDLED_THEMES
        .iter()
        .find(|theme| theme.name == theme_name)?;
    if dark {
        Some(theme.dark)
    } else if let Some(light) = theme.light {
        Some(light)
    } else {
        Some(theme.dark)
    }
}

fn system_theme_overlay(theme_name: &str, dark: bool) -> Option<String> {
    if let Some(path) = find_theme_directory_overlay_in(&theme_overlay_dirs(), theme_name, dark) {
        if let Ok(css) = std::fs::read_to_string(path) {
            return Some(css);
        }
    }
    bundled_theme(theme_name, dark).map(str::to_string)
}

fn update_system_theme_overlay(settings: &gio::Settings) {
    let theme_name = settings.string("gtk-theme");
    let css = system_theme_overlay(&theme_name, adw::StyleManager::default().is_dark());
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    THEME_OVERLAY_PROVIDER.with(|slot| {
        if let Some(previous) = slot.borrow_mut().take() {
            gtk::style_context_remove_provider_for_display(&display, &previous);
        }
        if let Some(css) = css {
            let provider = gtk::CssProvider::new();
            provider.load_from_string(&css);
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            *slot.borrow_mut() = Some(provider);
        }
    });
}

fn install_system_theme_matching() {
    if THEME_MATCHING_INSTALLED.with(|installed| installed.replace(true)) {
        return;
    }
    let settings = gio::Settings::new("org.gnome.desktop.interface");
    update_system_theme_overlay(&settings);
    let settings_theme = settings.clone();
    settings.connect_changed(Some("gtk-theme"), move |_, _| {
        update_system_theme_overlay(&settings_theme);
    });
    let settings_scheme = settings.clone();
    adw::StyleManager::default().connect_dark_notify(move |_| {
        update_system_theme_overlay(&settings_scheme);
    });
}

enum Event {
    Inventory(Inventory),
    Update(Result<UpdateCheck, String>),
    OperationFinished {
        operation: OperationKind,
        result: Result<(), String>,
    },
    AppImageCheck(Result<Vec<appimages::AppImageUpdate>, String>),
    AppImageOperation {
        operation: AppImageOperation,
        result: Result<String, String>,
    },
    FlatpakCheck(Result<Vec<FlatpakUpdate>, String>),
    FlatpakOperation(Result<String, String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OperationKind {
    StageUpdate,
    Reboot,
    SetAutoPolicy(String),
    FlatpakUpdate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppImageOperation {
    Install,
    Update,
    Rollback,
    Snapshot,
    RestoreSaved,
    Remove,
    Pause,
    Resume,
}

struct PackageRow {
    row: adw::ActionRow,
    haystack: String,
}

struct AppImageRow {
    row: adw::ActionRow,
    checkbox: gtk::CheckButton,
    path: String,
}

struct Ui {
    window: adw::ApplicationWindow,
    stack: gtk::Stack,
    content_page: adw::NavigationPage,
    sidebar_list: gtk::ListBox,
    sender: Sender<Event>,

    update_image_row: adw::ActionRow,
    update_version_row: adw::ActionRow,
    update_state_row: adw::ActionRow,
    update_status_row: adw::ActionRow,
    update_spinner: gtk::Spinner,
    update_action_button: gtk::Button,
    updates_banner: adw::Banner,
    stage_progress_dialog: RefCell<Option<adw::MessageDialog>>,
    auto_policy_row: adw::ComboRow,
    auto_timer_row: adw::ActionRow,
    update_available: Cell<bool>,
    staged_update: Cell<bool>,
    operation_busy: Cell<bool>,
    checking: Cell<bool>,
    suppress_policy_change: Cell<bool>,
    current_policy: RefCell<String>,
    current_timer: RefCell<String>,

    image_ref_row: adw::ActionRow,
    image_version_row: adw::ActionRow,
    image_digest_row: adw::ActionRow,
    image_state_row: adw::ActionRow,
    image_auto_update_row: adw::ActionRow,
    deployment_group: adw::PreferencesGroup,
    deployment_rows: RefCell<Vec<adw::ActionRow>>,
    layered_group: adw::PreferencesGroup,
    layered_rows: RefCell<Vec<adw::ActionRow>>,

    package_search: gtk::SearchEntry,
    package_group: adw::PreferencesGroup,
    package_count: gtk::Label,
    package_rows: Rc<RefCell<Vec<PackageRow>>>,

    flatpak_group: adw::PreferencesGroup,
    flatpak_rows: RefCell<Vec<adw::ActionRow>>,
    flatpak_status_row: adw::ActionRow,
    flatpak_status_spinner: gtk::Spinner,
    flatpak_menu_button: gtk::MenuButton,
    flatpak_updates_group: adw::PreferencesGroup,
    flatpak_update_rows: RefCell<Vec<adw::ActionRow>>,
    flatpak_busy: Cell<bool>,

    appimage_group: adw::PreferencesGroup,
    appimage_status_row: adw::ActionRow,
    appimage_status_spinner: gtk::Spinner,
    appimage_menu_button: gtk::MenuButton,
    appimage_rows: RefCell<Vec<AppImageRow>>,
    appimage_busy: Cell<bool>,
    appimage_check_interactive: Cell<bool>,
    appimage_pending_selection: RefCell<Vec<String>>,
}

fn main() -> glib::ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.iter().any(|argument| argument == "--version") {
        println!("castor {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    let _ = appimages::repair_desktop_exec_field_codes();
    if let Some(exit) = run_cli(&arguments) {
        return exit;
    }

    let application = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    application.connect_activate(activate);
    application.connect_open(|application, files, hint| {
        open_appimage_files(application, files, hint);
    });
    application.run()
}

fn run_cli(arguments: &[String]) -> Option<glib::ExitCode> {
    let json = arguments.iter().any(|argument| argument == "--json");
    let args: Vec<String> = arguments
        .iter()
        .filter(|argument| *argument != "--json")
        .cloned()
        .collect();
    let Some(command) = args.first().map(String::as_str) else {
        return None;
    };
    if matches!(command, "--help" | "-h" | "help") {
        print_cli_help();
        return Some(glib::ExitCode::SUCCESS);
    }
    if args.iter().any(|argument| argument == "--list-appimages") {
        return Some(cli_appimage_list(json));
    }
    if args
        .iter()
        .any(|argument| argument == "--check-appimage-updates")
    {
        return Some(cli_appimage_check(json));
    }
    if args.iter().any(|argument| argument == "--update-appimages") {
        return Some(cli_appimage_update(&[], true, json));
    }
    if let Some(index) = args
        .iter()
        .position(|argument| argument == "--install-appimage")
    {
        let paths = args[index + 1..].to_vec();
        return Some(cli_appimage_install(&paths, json));
    }

    match command {
        "appimage" => Some(cli_appimage(&args[1..], json)),
        "flatpak" => Some(cli_flatpak(&args[1..], json)),
        "status" => Some(cli_status(json)),
        "system" => Some(cli_system(&args[1..], json)),
        _ => None,
    }
}

fn cli_appimage(arguments: &[String], json: bool) -> glib::ExitCode {
    let Some(command) = arguments.first().map(String::as_str) else {
        return cli_error(json, "appimage requires a subcommand");
    };
    match command {
        "help" | "--help" | "-h" => {
            println!(
                "Usage: castor [--json] appimage <list|check|install|update|snapshot|restore|rollback|pause|resume|remove> [options] [paths]\n\n\
                 Commands:\n  \
                 list                         List installed AppImages\n  \
                 check                        Check all AppImages for updates\n  \
                 install <path>...            Install and integrate AppImages\n  \
                 update --all                 Update all unpaused AppImages\n  \
                 update <path>...             Manually update selected AppImages\n  \
                 snapshot <path>...           Save pinned snapshots (replaces existing)\n  \
                 restore [--no-pause] <path>...\n                               Restore pinned snapshots (pause by default)\n  \
                 rollback [--no-pause] <path>...\n                               Restore previous-version snapshots\n  \
                 pause <path>...              Pause automatic updates\n  \
                 resume <path>...             Resume automatic updates\n  \
                 remove [--keep-snapshots] <path>...\n                               Move to Trash and remove integration"
            );
            glib::ExitCode::SUCCESS
        }
        "list" => cli_appimage_list(json),
        "check" => cli_appimage_check(json),
        "install" => cli_appimage_install(&arguments[1..], json),
        "update" => {
            let all = arguments.iter().any(|argument| argument == "--all");
            let paths = cli_path_arguments(&arguments[1..]);
            if all && !paths.is_empty() {
                return cli_error(json, "appimage update accepts either --all or paths");
            }
            if !all && paths.is_empty() {
                return cli_error(json, "appimage update requires --all or one or more paths");
            }
            cli_appimage_update(&paths, all, json)
        }
        "snapshot" => {
            let paths = cli_path_arguments(&arguments[1..]);
            if paths.is_empty() {
                return cli_error(json, "appimage snapshot requires at least one path");
            }
            match appimages::save_snapshots(&paths) {
                Ok(saved) => {
                    if json {
                        cli_json(serde_json::json!({"snapshots": saved}))
                    } else {
                        for snapshot in saved {
                            println!(
                                "{}\t{}",
                                snapshot.app_path,
                                snapshot.version.unwrap_or_default()
                            );
                        }
                        glib::ExitCode::SUCCESS
                    }
                }
                Err(error) => cli_error(json, &error),
            }
        }
        "restore" => {
            let no_pause = arguments.iter().any(|argument| argument == "--no-pause");
            let paths = cli_path_arguments(&arguments[1..]);
            if paths.is_empty() {
                return cli_error(json, "appimage restore requires at least one path");
            }
            match appimages::restore_saved_snapshots(&paths, !no_pause) {
                Ok(restored) => {
                    if json {
                        cli_json(serde_json::json!({
                            "restored": restored,
                            "paused": !no_pause,
                        }))
                    } else {
                        for path in restored {
                            println!("{path}");
                        }
                        glib::ExitCode::SUCCESS
                    }
                }
                Err(error) => cli_error(json, &error),
            }
        }
        "remove" => {
            let keep_snapshots = arguments
                .iter()
                .any(|argument| argument == "--keep-snapshots");
            let paths = cli_path_arguments(&arguments[1..]);
            if paths.is_empty() {
                return cli_error(json, "appimage remove requires at least one path");
            }
            match appimages::remove_appimages(&paths, !keep_snapshots) {
                Ok(removed) => {
                    if json {
                        cli_json(serde_json::json!({
                            "removed": removed,
                            "snapshots_deleted": !keep_snapshots,
                        }))
                    } else {
                        for path in removed {
                            println!("{path}");
                        }
                        glib::ExitCode::SUCCESS
                    }
                }
                Err(error) => cli_error(json, &error),
            }
        }
        "rollback" => {
            let no_pause = arguments.iter().any(|argument| argument == "--no-pause");
            let paths = cli_path_arguments(&arguments[1..]);
            if paths.is_empty() {
                return cli_error(json, "appimage rollback requires at least one path");
            }
            match appimages::rollback_appimages(&paths, !no_pause) {
                Ok(rolled_back) => {
                    if json {
                        cli_json(serde_json::json!({
                            "rolled_back": rolled_back,
                            "paused": !no_pause,
                        }))
                    } else {
                        for path in rolled_back {
                            println!("{path}");
                        }
                        glib::ExitCode::SUCCESS
                    }
                }
                Err(error) => cli_error(json, &error),
            }
        }
        "pause" | "resume" => {
            let paused = command == "pause";
            let paths = cli_path_arguments(&arguments[1..]);
            if paths.is_empty() {
                return cli_error(json, "appimage pause/resume requires at least one path");
            }
            match appimages::set_paused(&paths, paused) {
                Ok(()) => {
                    if json {
                        cli_json(serde_json::json!({"paths": paths, "paused": paused}))
                    } else {
                        println!("{}", if paused { "paused" } else { "resumed" });
                        glib::ExitCode::SUCCESS
                    }
                }
                Err(error) => cli_error(json, &error),
            }
        }
        other => cli_error(json, &format!("unknown appimage subcommand {other:?}")),
    }
}

fn cli_flatpak(arguments: &[String], json: bool) -> glib::ExitCode {
    let Some(command) = arguments.first().map(String::as_str) else {
        return cli_error(json, "flatpak requires a subcommand");
    };
    match command {
        "help" | "--help" | "-h" => {
            println!(
                "Usage: castor [--json] flatpak <list|check|update> [--user] [--system]\n\n\
                 Commands:\n  \
                 list                         List installed Flatpak applications\n  \
                 check                        List available Flatpak updates\n  \
                 update                       Update all available Flatpaks\n\n\
                 With no scope flags, update checks both user and system installations and\n\
                 updates only the scopes that have updates."
            );
            glib::ExitCode::SUCCESS
        }
        "list" => match backend::read_flatpaks() {
            Ok(apps) => {
                if json {
                    cli_json(serde_json::json!({"flatpaks": apps}))
                } else {
                    for app in apps {
                        println!(
                            "{}\t{}\t{}\t{}\t{}",
                            app.id, app.name, app.version, app.origin, app.installation
                        );
                    }
                    glib::ExitCode::SUCCESS
                }
            }
            Err(error) => cli_error(json, &error),
        },
        "check" => match backend::check_flatpak_updates() {
            Ok(updates) => {
                if json {
                    cli_json(serde_json::json!({"updates": updates}))
                } else {
                    for update in updates {
                        println!(
                            "{}\t{}\t{}\t{}\t{}",
                            update.id,
                            update.name,
                            update.version,
                            update.origin,
                            update.installation
                        );
                    }
                    glib::ExitCode::SUCCESS
                }
            }
            Err(error) => cli_error(json, &error),
        },
        "update" => {
            let explicit_user = arguments.iter().any(|argument| argument == "--user");
            let explicit_system = arguments.iter().any(|argument| argument == "--system");
            let want_user = explicit_user || !explicit_system;
            let want_system = explicit_system || !explicit_user;
            let result = (|| {
                let updates = backend::check_flatpak_updates()?;
                let mut updated = Vec::new();
                let mut errors = Vec::new();
                if want_user && updates.iter().any(|update| update.installation == "user") {
                    match backend::update_user_flatpaks() {
                        Ok(()) => updated.push("user"),
                        Err(error) => errors.push(format!("user installation: {error}")),
                    }
                }
                if want_system && updates.iter().any(|update| update.installation == "system") {
                    match execute_privileged(
                        &OperationKind::FlatpakUpdate,
                        &["flatpak-update".to_string()],
                    ) {
                        Ok(()) => updated.push("system"),
                        Err(error) => errors.push(format!("system installation: {error}")),
                    }
                }
                if errors.is_empty() {
                    Ok(updated)
                } else {
                    Err(errors.join("; "))
                }
            })();
            match result {
                Ok(updated) => {
                    if json {
                        cli_json(serde_json::json!({"updated": updated}))
                    } else {
                        if updated.is_empty() {
                            println!("No Flatpak updates available");
                        } else {
                            println!("Updated {}", updated.join(", "));
                        }
                        glib::ExitCode::SUCCESS
                    }
                }
                Err(error) => cli_error(json, &error),
            }
        }
        other => cli_error(json, &format!("unknown flatpak subcommand {other:?}")),
    }
}

fn cli_appimage_list(json: bool) -> glib::ExitCode {
    match appimages::read_appimages() {
        Ok(apps) => {
            if json {
                cli_json(serde_json::json!({"appimages": apps}))
            } else {
                for app in apps {
                    println!(
                        "{}\t{}\t{}\t{}",
                        app.name,
                        app.path,
                        app.current_version.unwrap_or_default(),
                        app.manager.unwrap_or_default()
                    );
                }
                glib::ExitCode::SUCCESS
            }
        }
        Err(error) => cli_error(json, &error),
    }
}

fn cli_status(json: bool) -> glib::ExitCode {
    let inventory = backend::collect_inventory();
    if json {
        return cli_json(serde_json::json!({"inventory": inventory}));
    }
    let deployments = inventory.deployments.len();
    let booted = inventory
        .deployments
        .iter()
        .find(|deployment| deployment.booted);
    if let Some(deployment) = booted {
        println!(
            "Image: {} {}",
            deployment.image_display(),
            deployment.version
        );
    }
    println!(
        "Deployments: {deployments}\nPackages: {}\nFlatpaks: {}\nAppImages: {}",
        inventory.packages.len(),
        inventory.flatpaks.len(),
        inventory.appimages.len()
    );
    println!(
        "Automatic system policy: {} ({})",
        inventory.auto_update_policy, inventory.auto_update_timer
    );
    for error in [
        inventory.image_error,
        inventory.packages_error,
        inventory.flatpaks_error,
        inventory.appimages_error,
    ]
    .into_iter()
    .flatten()
    {
        eprintln!("castor: {error}");
    }
    glib::ExitCode::SUCCESS
}

fn cli_system(arguments: &[String], json: bool) -> glib::ExitCode {
    let Some(command) = arguments.first().map(String::as_str) else {
        return cli_error(json, "system requires a subcommand");
    };
    match command {
        "help" | "--help" | "-h" => {
            println!(
                "Usage: castor [--json] system <check|stage|reboot|policy> [policy]\n\n\
                 Commands:\n  \
                 check                        Check for an rpm-ostree image update\n  \
                 stage                        Download and stage the image update (authenticated)\n  \
                 reboot                       Restart into a staged update\n  \
                 policy <none|check|stage|apply>\n                               Set the rpm-ostreed automatic-update policy (authenticated)"
            );
            glib::ExitCode::SUCCESS
        }
        "check" => match backend::check_update() {
            Ok(check) => {
                if json {
                    cli_json(serde_json::json!({"update": check}))
                } else if check.available {
                    println!("Update available");
                    if let Some(size) = check.size {
                        println!("Size: {size}");
                    }
                    if let Some(layers) = check.layers {
                        println!("Layers: {layers}");
                    }
                    glib::ExitCode::SUCCESS
                } else {
                    println!("No image update available");
                    glib::ExitCode::SUCCESS
                }
            }
            Err(error) => cli_error(json, &error),
        },
        "stage" => {
            match execute_privileged(&OperationKind::StageUpdate, &["stage-update".to_string()]) {
                Ok(()) => {
                    if json {
                        cli_json(serde_json::json!({"staged": true}))
                    } else {
                        println!("System update staged");
                        glib::ExitCode::SUCCESS
                    }
                }
                Err(error) => cli_error(json, &error),
            }
        }
        "reboot" => match execute_privileged(&OperationKind::Reboot, &["reboot".to_string()]) {
            Ok(()) => {
                if json {
                    cli_json(serde_json::json!({"reboot_requested": true}))
                } else {
                    println!("Reboot requested");
                    glib::ExitCode::SUCCESS
                }
            }
            Err(error) => cli_error(json, &error),
        },
        "policy" => {
            let Some(policy) = arguments.get(1).map(String::as_str) else {
                return cli_error(json, "system policy requires none, check, stage, or apply");
            };
            if !POLICY_VALUES.contains(&policy) {
                return cli_error(json, &format!("unknown automatic-update policy {policy:?}"));
            }
            let arguments = ["set-auto-policy".to_string(), policy.to_string()];
            match execute_privileged(
                &OperationKind::SetAutoPolicy(policy.to_string()),
                &arguments,
            ) {
                Ok(()) => {
                    if json {
                        cli_json(serde_json::json!({"policy": policy}))
                    } else {
                        println!("Automatic update policy set to {policy}");
                        glib::ExitCode::SUCCESS
                    }
                }
                Err(error) => cli_error(json, &error),
            }
        }
        other => cli_error(json, &format!("unknown system subcommand {other:?}")),
    }
}

fn cli_appimage_check(json: bool) -> glib::ExitCode {
    match appimages::check_updates() {
        Ok(updates) => {
            if json {
                cli_json(serde_json::json!({"updates": updates}))
            } else {
                for update in updates {
                    println!(
                        "{}\t{}",
                        update.path,
                        update
                            .version
                            .unwrap_or_else(|| "update available".to_string())
                    );
                }
                glib::ExitCode::SUCCESS
            }
        }
        Err(error) => cli_error(json, &error),
    }
}

fn cli_appimage_update(paths: &[String], all: bool, json: bool) -> glib::ExitCode {
    let result = if all {
        appimages::update_all()
    } else {
        appimages::update_appimages(paths, true)
    };
    match result {
        Ok(updated) => {
            if json {
                cli_json(serde_json::json!({"updated": updated}))
            } else {
                for update in updated {
                    println!("{update}");
                }
                glib::ExitCode::SUCCESS
            }
        }
        Err(error) => cli_error(json, &error),
    }
}

fn cli_appimage_install(paths: &[String], json: bool) -> glib::ExitCode {
    if paths.is_empty() {
        return cli_error(json, "appimage install requires at least one path");
    }
    let mut installed = Vec::new();
    for path in paths {
        match appimages::install_appimage(Path::new(path)) {
            Ok(app) => installed.push(app),
            Err(error) => return cli_error(json, &error),
        }
    }
    if json {
        cli_json(serde_json::json!({"appimages": installed}))
    } else {
        for app in installed {
            println!("{}\t{}", app.name, app.path);
        }
        glib::ExitCode::SUCCESS
    }
}

fn cli_path_arguments(arguments: &[String]) -> Vec<String> {
    arguments
        .iter()
        .filter(|argument| !argument.starts_with("--"))
        .cloned()
        .collect()
}

fn cli_json(data: serde_json::Value) -> glib::ExitCode {
    match serde_json::to_string_pretty(&serde_json::json!({"ok": true, "data": data})) {
        Ok(text) => {
            println!("{text}");
            glib::ExitCode::SUCCESS
        }
        Err(error) => cli_error(true, &format!("could not encode JSON: {error}")),
    }
}

fn cli_error(json: bool, message: &str) -> glib::ExitCode {
    if json {
        match serde_json::to_string(&serde_json::json!({"ok": false, "error": message})) {
            Ok(text) => println!("{text}"),
            Err(_) => eprintln!("castor: {message}"),
        }
    } else {
        eprintln!("castor: {message}");
    }
    glib::ExitCode::FAILURE
}

fn print_cli_help() {
    println!(
        "Castor {}\n\n\
         Usage:\n  \
         castor [--json] appimage <list|check|install|update|snapshot|restore|rollback|pause|resume|remove> ...\n  \
         castor [--json] flatpak <list|check|update> ...\n  \
         castor [--json] status\n  \
         castor [--json] system <check|stage|reboot|policy> ...\n  \
         castor <AppImage>            Open an AppImage with Castor\n  \
         castor                        Start the GUI\n\n\
         --json emits a stable {{\"ok\": true, \"data\": ...}} result and\n\
         {{\"ok\": false, \"error\": ...}} on failure. Commands never prompt\n\
         except where system authorization is required. See AGENTS.md.\n\n\
         Legacy flags --list-appimages, --check-appimage-updates,\n\
         --update-appimages, and --install-appimage remain supported.",
        env!("CARGO_PKG_VERSION")
    );
}

fn activate(application: &adw::Application) {
    if let Some(ui) = CURRENT_UI.with(|slot| slot.borrow().clone()) {
        ui.window.present();
        return;
    }

    install_system_theme_matching();
    let ui = Ui::new(application);
    ui.window.present();
    CURRENT_UI.with(|slot| *slot.borrow_mut() = Some(ui.clone()));
    ui.install_pending_appimage_files();
}

fn open_appimage_files(application: &adw::Application, files: &[gio::File], _hint: &str) {
    let paths: Vec<PathBuf> = files.iter().filter_map(|file| file.path()).collect();
    if paths.is_empty() {
        return;
    }
    PENDING_APPIMAGE_FILES.with(|slot| slot.borrow_mut().extend(paths));
    let existing = CURRENT_UI.with(|slot| slot.borrow().clone());
    if let Some(ui) = existing {
        ui.install_pending_appimage_files();
    } else {
        activate(application);
    }
}

fn dropped_appimage_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("appimage"))
}

fn dropped_appimages_from_file_list(value: &glib::Value) -> Vec<PathBuf> {
    let Some(files) = value.get::<gtk::gdk::FileList>().ok() else {
        return Vec::new();
    };
    files
        .files()
        .into_iter()
        .filter_map(|file| file.path())
        .filter(|path| dropped_appimage_file(path))
        .collect()
}

fn dropped_appimages_from_text(value: &glib::Value) -> Vec<PathBuf> {
    let Some(text) = value.get::<String>().ok() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let path = if line.starts_with("file://") {
            gio::File::for_uri(line).path()
        } else {
            let path = PathBuf::from(line);
            path.is_absolute().then_some(path)
        };
        if let Some(path) = path.filter(|path| dropped_appimage_file(path)) {
            paths.push(path);
        }
    }
    paths
}

fn action_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_activatable(false);
    row.set_title_lines(1);
    row.set_subtitle_lines(1);
    row
}

fn scrolled_page(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(900);
    clamp.set_tightening_threshold(700);
    clamp.set_child(Some(child));

    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled.set_vexpand(true);
    scrolled.set_child(Some(&clamp));
    scrolled
}

fn clear_group_rows(group: &adw::PreferencesGroup, rows: &RefCell<Vec<adw::ActionRow>>) {
    let old_rows: Vec<adw::ActionRow> = rows.borrow_mut().drain(..).collect();
    for row in old_rows {
        group.remove(&row);
    }
}

fn automatic_update_subtitle(policy: &str, timer: &str) -> String {
    let policy_label = match policy {
        "none" => "Off",
        "check" => "Check for updates only",
        "stage" => "Download and stage",
        "apply" => "Download, stage, and reboot",
        other => other,
    };

    if policy == "none" && timer == "disabled" {
        "Off — timer disabled".to_string()
    } else if timer == "unknown" {
        policy_label.to_string()
    } else {
        format!("{policy_label} — timer {timer}")
    }
}

fn policy_index(policy: &str) -> u32 {
    POLICY_VALUES
        .iter()
        .position(|candidate| *candidate == policy)
        .unwrap_or(0) as u32
}

fn policy_from_index(index: u32) -> Option<&'static str> {
    POLICY_VALUES.get(index as usize).copied()
}

fn timer_state_label(timer: &str) -> String {
    match timer {
        "enabled" => "Enabled".to_string(),
        "disabled" => "Disabled".to_string(),
        "static" => "Static".to_string(),
        "masked" => "Masked".to_string(),
        "unknown" => "Unknown".to_string(),
        other => other.to_string(),
    }
}

fn deployment_state(deployments: &[Deployment]) -> &'static str {
    if deployments.iter().any(|deployment| deployment.staged) {
        "Update staged — applies on next start"
    } else if deployments.iter().any(|deployment| deployment.booted) {
        "Booted deployment"
    } else {
        "No booted deployment found"
    }
}

fn format_timestamp(timestamp: Option<i64>) -> Option<String> {
    let datetime = glib::DateTime::from_unix_local(timestamp?).ok()?;
    datetime
        .format("%Y-%m-%d %H:%M")
        .ok()
        .map(|value| value.to_string())
}

impl Ui {
    fn new(application: &adw::Application) -> Rc<Self> {
        let (sender, receiver) = mpsc::channel::<Event>();

        // Updates page
        let updates_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let updates_preferences = adw::PreferencesPage::new();
        let updates_banner = adw::Banner::new("Update staged — applies on next start");
        updates_banner.set_button_label(Some("Restart & Update"));
        updates_banner.set_revealed(false);
        updates_page.append(&updates_banner);
        updates_page.append(&updates_preferences);
        updates_preferences.set_vexpand(true);

        let image_group = adw::PreferencesGroup::new();
        image_group.set_title("System image");
        image_group.set_description(Some(
            "Read from the booted rpm-ostree deployment and the update check.",
        ));
        let update_image_row = action_row("Image", "Loading…");
        let update_version_row = action_row("Version", "Loading…");
        let update_state_row = action_row("Deployment", "Loading…");
        image_group.add(&update_image_row);
        image_group.add(&update_version_row);
        image_group.add(&update_state_row);
        updates_preferences.add(&image_group);

        let update_group = adw::PreferencesGroup::new();
        update_group.set_title("System update");
        update_group.set_description(Some(
            "Checking only reads metadata. Downloading and staging requires administrator authentication.",
        ));
        let update_status_row = action_row("Status", "Checking for updates…");
        let update_spinner = gtk::Spinner::new();
        update_spinner.set_valign(gtk::Align::Center);
        update_spinner.set_size_request(16, 16);
        update_spinner.set_visible(false);
        let update_action_button = gtk::Button::with_label("Download & Stage");
        update_action_button.add_css_class("suggested-action");
        update_action_button.set_valign(gtk::Align::Center);
        update_action_button.set_visible(false);
        update_action_button.set_tooltip_text(Some("Download and stage the available update"));
        update_status_row.add_suffix(&update_spinner);
        update_status_row.add_suffix(&update_action_button);
        update_group.add(&update_status_row);
        updates_preferences.add(&update_group);

        let automatic_group = adw::PreferencesGroup::new();
        automatic_group.set_title("Automatic upgrades");
        automatic_group.set_description(Some(
            "Changes require administrator authentication and are applied to rpm-ostreed.",
        ));
        let policy_model = gtk::StringList::new(&POLICY_LABELS);
        let auto_policy_row = adw::ComboRow::new();
        auto_policy_row.set_title("Policy");
        auto_policy_row.set_model(Some(&policy_model));
        auto_policy_row.set_selected(0);
        auto_policy_row.set_sensitive(false);
        let auto_timer_row = action_row("Timer", "Loading…");
        automatic_group.add(&auto_policy_row);
        automatic_group.add(&auto_timer_row);
        updates_preferences.add(&automatic_group);

        // Installed page
        let installed_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let installed_content = gtk::Box::new(gtk::Orientation::Vertical, 10);
        installed_content.set_margin_top(18);
        installed_content.set_margin_bottom(24);
        installed_content.set_margin_start(18);
        installed_content.set_margin_end(18);

        let package_search = gtk::SearchEntry::new();
        package_search.set_placeholder_text(Some("Search installed packages"));
        package_search.set_hexpand(true);
        let package_count = gtk::Label::new(Some("Loading…"));
        package_count.set_xalign(0.0);
        package_count.add_css_class("dim-label");
        let package_group = adw::PreferencesGroup::new();
        package_group.set_title("Installed RPM packages");
        package_group.set_description(Some("Loading packages…"));
        let package_rows = Rc::new(RefCell::new(Vec::<PackageRow>::new()));
        installed_content.append(&package_search);
        installed_content.append(&package_count);
        installed_content.append(&package_group);
        installed_page.append(&scrolled_page(&installed_content));

        // Flatpaks page
        let flatpaks_page = adw::PreferencesPage::new();
        let flatpak_group = adw::PreferencesGroup::new();
        flatpak_group.set_title("Installed Flatpak applications");
        flatpak_group.set_description(Some("Loading Flatpak applications…"));
        let flatpak_actions_menu = gio::Menu::new();
        flatpak_actions_menu.append(Some("Check for updates"), Some("win.flatpak-check"));
        flatpak_actions_menu.append(Some("Update all Flatpaks"), Some("win.flatpak-update"));
        let flatpak_menu_button = gtk::MenuButton::new();
        flatpak_menu_button.set_icon_name("open-menu-symbolic");
        flatpak_menu_button.set_tooltip_text(Some("Flatpak actions"));
        flatpak_menu_button.set_menu_model(Some(&flatpak_actions_menu));
        flatpak_group.set_header_suffix(Some(&flatpak_menu_button));
        let flatpak_status_row = action_row("Status", "Ready");
        let flatpak_status_spinner = gtk::Spinner::new();
        flatpak_status_spinner.set_valign(gtk::Align::Center);
        flatpak_status_spinner.set_size_request(16, 16);
        flatpak_status_spinner.set_visible(false);
        flatpak_status_row.add_suffix(&flatpak_status_spinner);
        flatpak_group.add(&flatpak_status_row);
        flatpaks_page.add(&flatpak_group);
        let flatpak_updates_group = adw::PreferencesGroup::new();
        flatpak_updates_group.set_title("Available Flatpak updates");
        flatpak_updates_group.set_visible(false);
        flatpaks_page.add(&flatpak_updates_group);
        let flatpak_rows = RefCell::new(Vec::<adw::ActionRow>::new());
        let flatpak_update_rows = RefCell::new(Vec::<adw::ActionRow>::new());

        // AppImages page
        let appimages_page = adw::PreferencesPage::new();
        let appimage_group = adw::PreferencesGroup::new();
        appimage_group.set_title("Installed AppImages");
        appimage_group.set_description(Some("Loading AppImages…"));
        let appimage_actions_menu = gio::Menu::new();
        appimage_actions_menu.append(Some("Install AppImage…"), Some("win.appimage-install"));
        appimage_actions_menu.append(Some("Check for updates"), Some("win.appimage-check"));
        appimage_actions_menu.append(Some("Update selected"), Some("win.appimage-update"));
        appimage_actions_menu.append(
            Some("Save snapshot of selected"),
            Some("win.appimage-snapshot"),
        );
        appimage_actions_menu.append(
            Some("Restore saved snapshot…"),
            Some("win.appimage-restore-saved"),
        );
        appimage_actions_menu.append(
            Some("Roll back previous version…"),
            Some("win.appimage-rollback"),
        );
        appimage_actions_menu.append(Some("Pause selected updates"), Some("win.appimage-pause"));
        appimage_actions_menu.append(Some("Resume selected updates"), Some("win.appimage-resume"));
        appimage_actions_menu.append(
            Some("Remove selected AppImages…"),
            Some("win.appimage-remove"),
        );
        let appimage_menu_button = gtk::MenuButton::new();
        appimage_menu_button.set_icon_name("open-menu-symbolic");
        appimage_menu_button.set_tooltip_text(Some("AppImage actions"));
        appimage_menu_button.set_menu_model(Some(&appimage_actions_menu));
        appimage_group.set_header_suffix(Some(&appimage_menu_button));
        let appimage_status_row = action_row("Status", "Select AppImages for actions");
        let appimage_status_spinner = gtk::Spinner::new();
        appimage_status_spinner.set_valign(gtk::Align::Center);
        appimage_status_spinner.set_size_request(16, 16);
        appimage_status_spinner.set_visible(false);
        appimage_status_row.add_suffix(&appimage_status_spinner);
        appimage_group.add(&appimage_status_row);
        appimages_page.add(&appimage_group);
        let appimage_rows = RefCell::new(Vec::<AppImageRow>::new());

        // Image page
        let image_page = adw::PreferencesPage::new();
        let current_image_group = adw::PreferencesGroup::new();
        current_image_group.set_title("Custom image");
        current_image_group.set_description(Some(
            "The custom BlueBuild/rpm-ostree image currently booted on this host.",
        ));
        let image_ref_row = action_row("Image", "Loading…");
        let image_version_row = action_row("Version", "Loading…");
        let image_digest_row = action_row("Digest", "Loading…");
        image_digest_row.set_subtitle_selectable(true);
        let image_state_row = action_row("Deployment", "Loading…");
        current_image_group.add(&image_ref_row);
        current_image_group.add(&image_version_row);
        current_image_group.add(&image_digest_row);
        current_image_group.add(&image_state_row);
        image_page.add(&current_image_group);

        let deployment_group = adw::PreferencesGroup::new();
        deployment_group.set_title("Deployments");
        deployment_group.set_description(Some(
            "Booted, staged, and previous deployments from rpm-ostree.",
        ));
        image_page.add(&deployment_group);
        let deployment_rows = RefCell::new(Vec::<adw::ActionRow>::new());

        let layered_group = adw::PreferencesGroup::new();
        layered_group.set_title("Local changes");
        layered_group.set_description(Some(
            "Packages layered locally and base package removals requested on this deployment.",
        ));
        image_page.add(&layered_group);
        let layered_rows = RefCell::new(Vec::<adw::ActionRow>::new());

        let image_automatic_group = adw::PreferencesGroup::new();
        image_automatic_group.set_title("Automatic upgrades");
        let image_auto_update_row = action_row("Current policy", "Loading…");
        image_automatic_group.add(&image_auto_update_row);
        image_page.add(&image_automatic_group);

        let pages: Vec<gtk::Widget> = vec![
            updates_page.upcast(),
            installed_page.upcast(),
            flatpaks_page.upcast(),
            appimages_page.upcast(),
            image_page.upcast(),
        ];

        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        for (page, id) in pages.iter().zip(PAGE_IDS) {
            stack.add_named(page, Some(id));
        }

        let content_header = adw::HeaderBar::new();
        let refresh_button = gtk::Button::from_icon_name("view-refresh-symbolic");
        refresh_button.set_tooltip_text(Some("Refresh all data (F5)"));
        refresh_button.set_action_name(Some("win.refresh"));
        content_header.pack_start(&refresh_button);
        let content_toolbar = adw::ToolbarView::new();
        content_toolbar.add_top_bar(&content_header);
        content_toolbar.set_content(Some(&stack));
        let content_page = adw::NavigationPage::new(&content_toolbar, "Updates");

        // Sidebar
        let sidebar_list = gtk::ListBox::new();
        sidebar_list.set_selection_mode(gtk::SelectionMode::Single);
        sidebar_list.add_css_class("navigation-sidebar");
        sidebar_list.set_margin_top(6);
        sidebar_list.set_margin_bottom(6);

        for (title, icon_name) in PAGE_TITLES.iter().zip(PAGE_ICONS) {
            let row = gtk::ListBoxRow::new();
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            content.set_margin_top(10);
            content.set_margin_bottom(10);
            content.set_margin_start(12);
            content.set_margin_end(12);
            let icon = gtk::Image::from_icon_name(icon_name);
            icon.set_pixel_size(16);
            let label = gtk::Label::new(Some(title));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            content.append(&icon);
            content.append(&label);
            row.set_child(Some(&content));
            sidebar_list.append(&row);
        }

        let sidebar_header = adw::HeaderBar::new();
        sidebar_header.set_title_widget(Some(&adw::WindowTitle::new(
            APP_NAME,
            "Software Management",
        )));

        let menu = gio::Menu::new();
        menu.append(Some("Refresh"), Some("win.refresh"));
        let app_section = gio::Menu::new();
        app_section.append(Some("About Castor"), Some("win.about"));
        app_section.append(Some("Quit"), Some("win.quit"));
        menu.append_section(None, &app_section);

        let menu_button = gtk::MenuButton::new();
        menu_button.set_icon_name("open-menu-symbolic");
        menu_button.set_tooltip_text(Some("Main menu"));
        menu_button.set_menu_model(Some(&menu));
        menu_button.set_primary(true);
        sidebar_header.pack_end(&menu_button);

        let sidebar_toolbar = adw::ToolbarView::new();
        sidebar_toolbar.add_top_bar(&sidebar_header);
        sidebar_toolbar.set_content(Some(&sidebar_list));
        let sidebar_page = adw::NavigationPage::new(&sidebar_toolbar, APP_NAME);

        let split = adw::NavigationSplitView::new();
        split.set_sidebar(Some(&sidebar_page));
        split.set_content(Some(&content_page));
        split.set_min_sidebar_width(220.0);
        split.set_max_sidebar_width(280.0);
        split.set_sidebar_width_fraction(0.22);
        split.set_collapsed(false);

        let window = adw::ApplicationWindow::builder()
            .application(application)
            .title(APP_NAME)
            .default_width(1120)
            .default_height(760)
            .content(&split)
            .build();
        window.set_size_request(840, 560);

        let ui = Rc::new(Self {
            window,
            stack,
            content_page,
            sidebar_list,
            sender,
            update_image_row,
            update_version_row,
            update_state_row,
            update_status_row,
            update_spinner,
            update_action_button,
            updates_banner,
            stage_progress_dialog: RefCell::new(None),
            auto_policy_row,
            auto_timer_row,
            update_available: Cell::new(false),
            staged_update: Cell::new(false),
            operation_busy: Cell::new(false),
            checking: Cell::new(false),
            suppress_policy_change: Cell::new(false),
            current_policy: RefCell::new("none".to_string()),
            current_timer: RefCell::new("unknown".to_string()),
            image_ref_row,
            image_version_row,
            image_digest_row,
            image_state_row,
            image_auto_update_row,
            deployment_group,
            deployment_rows,
            layered_group,
            layered_rows,
            package_search,
            package_group,
            package_count,
            package_rows,
            flatpak_group,
            flatpak_rows,
            flatpak_status_row,
            flatpak_status_spinner,
            flatpak_menu_button,
            flatpak_updates_group,
            flatpak_update_rows,
            flatpak_busy: Cell::new(false),
            appimage_group,
            appimage_status_row,
            appimage_status_spinner,
            appimage_menu_button,
            appimage_rows,
            appimage_busy: Cell::new(false),
            appimage_check_interactive: Cell::new(false),
            appimage_pending_selection: RefCell::new(Vec::new()),
        });

        ui.wire(application);
        ui.start_event_loop(receiver);
        ui.refresh();
        ui.start_appimage_update_check(false);
        ui
    }

    fn wire(self: &Rc<Self>, application: &adw::Application) {
        let weak = Rc::downgrade(self);
        self.sidebar_list.connect_row_selected(move |_, row| {
            if let (Some(ui), Some(row)) = (weak.upgrade(), row) {
                ui.show_page(row.index() as usize);
            }
        });
        if let Some(row) = self.sidebar_list.row_at_index(0) {
            self.sidebar_list.select_row(Some(&row));
        }

        let weak = Rc::downgrade(self);
        application.connect_shutdown(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.update_spinner.set_spinning(false);
            }
        });

        let weak = Rc::downgrade(self);
        self.package_search.connect_search_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.apply_package_filter();
            }
        });

        let weak = Rc::downgrade(self);
        self.update_action_button.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.prompt_stage_update();
            }
        });

        let weak = Rc::downgrade(self);
        self.updates_banner.connect_button_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.prompt_reboot();
            }
        });

        let weak = Rc::downgrade(self);
        self.auto_policy_row.connect_selected_notify(move |row| {
            if let Some(ui) = weak.upgrade() {
                ui.handle_policy_selection(row.selected());
            }
        });

        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "refresh", move || {
            if let Some(ui) = weak.upgrade() {
                ui.refresh();
                ui.start_appimage_update_check(false);
            }
        });

        let window = self.window.clone();
        add_window_action(&self.window, "about", move || {
            show_about(&window);
        });

        let window = self.window.clone();
        add_window_action(&self.window, "quit", move || {
            window.close();
        });

        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "appimage-install", move || {
            if let Some(ui) = weak.upgrade() {
                ui.choose_appimage_file();
            }
        });
        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "appimage-check", move || {
            if let Some(ui) = weak.upgrade() {
                ui.start_appimage_update_check(true);
            }
        });
        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "appimage-update", move || {
            if let Some(ui) = weak.upgrade() {
                ui.start_appimage_update();
            }
        });
        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "appimage-snapshot", move || {
            if let Some(ui) = weak.upgrade() {
                ui.prompt_appimage_snapshot();
            }
        });
        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "appimage-restore-saved", move || {
            if let Some(ui) = weak.upgrade() {
                ui.prompt_appimage_restore(true);
            }
        });
        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "appimage-rollback", move || {
            if let Some(ui) = weak.upgrade() {
                ui.prompt_appimage_restore(false);
            }
        });
        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "appimage-pause", move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_selected_appimages_paused(true);
            }
        });
        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "appimage-resume", move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_selected_appimages_paused(false);
            }
        });
        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "appimage-remove", move || {
            if let Some(ui) = weak.upgrade() {
                ui.prompt_appimage_remove();
            }
        });
        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "flatpak-check", move || {
            if let Some(ui) = weak.upgrade() {
                ui.start_flatpak_update_check();
            }
        });
        let weak = Rc::downgrade(self);
        add_window_action(&self.window, "flatpak-update", move || {
            if let Some(ui) = weak.upgrade() {
                ui.start_flatpak_update();
            }
        });

        let file_drop_target = gtk::DropTarget::new(
            gtk::gdk::FileList::static_type(),
            gtk::gdk::DragAction::COPY,
        );
        file_drop_target.set_preload(true);
        file_drop_target.connect_accept(|_, _| true);
        let weak = Rc::downgrade(self);
        file_drop_target.connect_drop(move |_, value, _, _| {
            let paths = dropped_appimages_from_file_list(value);
            if paths.is_empty() {
                if let Some(ui) = weak.upgrade() {
                    ui.appimage_status_row
                        .set_subtitle("Drop AppImage files to install");
                }
                return false;
            }
            if let Some(ui) = weak.upgrade() {
                ui.queue_appimage_install(paths);
            }
            true
        });
        self.window.add_controller(file_drop_target);

        let text_drop_target = gtk::DropTarget::new(glib::Type::STRING, gtk::gdk::DragAction::COPY);
        text_drop_target.set_preload(true);
        text_drop_target
            .connect_accept(|_, drop| drop.formats().contain_mime_type("text/uri-list"));
        let weak = Rc::downgrade(self);
        text_drop_target.connect_drop(move |_, value, _, _| {
            let paths = dropped_appimages_from_text(value);
            if paths.is_empty() {
                if let Some(ui) = weak.upgrade() {
                    ui.appimage_status_row
                        .set_subtitle("Drop AppImage files to install");
                }
                return false;
            }
            if let Some(ui) = weak.upgrade() {
                ui.queue_appimage_install(paths);
            }
            true
        });
        self.window.add_controller(text_drop_target);

        application.set_accels_for_action("win.refresh", &["F5", "<Control>r"]);
        application.set_accels_for_action("win.quit", &["<Control>q"]);
    }

    fn start_event_loop(self: &Rc<Self>, receiver: Receiver<Event>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(100), move || {
            loop {
                match receiver.try_recv() {
                    Ok(event) => {
                        let Some(ui) = weak.upgrade() else {
                            return glib::ControlFlow::Break;
                        };
                        ui.handle_event(event);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return glib::ControlFlow::Break,
                }
            }
            glib::ControlFlow::Continue
        });
    }

    fn show_page(&self, index: usize) {
        let Some(id) = PAGE_IDS.get(index) else {
            return;
        };
        let Some(title) = PAGE_TITLES.get(index) else {
            return;
        };
        self.stack.set_visible_child_name(id);
        self.content_page.set_title(title);
    }

    fn refresh(&self) {
        if self.operation_busy.get() {
            return;
        }

        self.checking.set(true);
        self.update_available.set(false);
        self.refresh_update_action_button();
        self.update_status_row.set_title("Status");
        self.update_status_row.set_subtitle("Checking for updates…");
        self.update_spinner.set_visible(true);
        self.update_spinner.set_spinning(true);

        let sender = self.sender.clone();
        thread::spawn(move || {
            let _ = sender.send(Event::Inventory(backend::collect_inventory()));
        });

        let sender = self.sender.clone();
        thread::spawn(move || {
            let _ = sender.send(Event::Update(backend::check_update()));
        });
    }

    fn selected_appimage_paths(&self) -> Vec<String> {
        self.appimage_rows
            .borrow()
            .iter()
            .filter(|row| row.checkbox.is_active())
            .map(|row| row.path.clone())
            .collect()
    }

    fn begin_appimage_busy(&self, message: &str) -> bool {
        if self.appimage_busy.replace(true) {
            return false;
        }
        self.appimage_menu_button.set_sensitive(false);
        self.appimage_status_spinner.set_visible(true);
        self.appimage_status_spinner.set_spinning(true);
        self.appimage_status_row.set_subtitle(message);
        true
    }

    fn end_appimage_busy(&self) {
        self.appimage_busy.set(false);
        self.appimage_menu_button.set_sensitive(true);
        self.appimage_status_spinner.set_spinning(false);
        self.appimage_status_spinner.set_visible(false);
    }

    fn start_appimage_update_check(self: &Rc<Self>, interactive: bool) {
        if !self.begin_appimage_busy("Checking AppImage update sources…") {
            return;
        }
        self.appimage_check_interactive.set(interactive);
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = appimages::check_updates();
            let _ = sender.send(Event::AppImageCheck(result));
        });
    }

    fn start_appimage_update(self: &Rc<Self>) {
        let paths = self.selected_appimage_paths();
        if paths.is_empty() {
            self.appimage_status_row
                .set_subtitle("Select one or more AppImages first");
            return;
        }
        if !self.begin_appimage_busy("Updating selected AppImages…") {
            return;
        }
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = appimages::update_appimages(&paths, true)
                .map(|updated| format!("Updated {} AppImage(s)", updated.len()));
            let _ = sender.send(Event::AppImageOperation {
                operation: AppImageOperation::Update,
                result,
            });
        });
    }

    fn prompt_appimage_snapshot(self: &Rc<Self>) {
        let paths = self.selected_appimage_paths();
        if paths.is_empty() {
            self.appimage_status_row
                .set_subtitle("Select one or more AppImages first");
            return;
        }
        if self.appimage_busy.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        confirm_action(
            &self.window,
            "Save AppImage snapshot?",
            "Castor will save the current AppImage files as pinned snapshots. Any existing saved snapshots for the selected apps will be replaced.",
            "Save Snapshot",
            "save-snapshot",
            adw::ResponseAppearance::Suggested,
            move || {
                if let Some(ui) = weak.upgrade() {
                    ui.start_appimage_snapshot(paths.clone());
                }
            },
            || {},
        );
    }

    fn start_appimage_snapshot(self: &Rc<Self>, paths: Vec<String>) {
        if paths.is_empty() || !self.begin_appimage_busy("Saving AppImage snapshots…") {
            return;
        }
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = appimages::save_snapshots(&paths)
                .map(|saved| format!("Saved {} AppImage snapshot(s)", saved.len()));
            let _ = sender.send(Event::AppImageOperation {
                operation: AppImageOperation::Snapshot,
                result,
            });
        });
    }

    fn prompt_appimage_remove(self: &Rc<Self>) {
        let paths = self.selected_appimage_paths();
        if paths.is_empty() {
            self.appimage_status_row
                .set_subtitle("Select one or more AppImages first");
            return;
        }
        if self.appimage_busy.get() {
            return;
        }
        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some("Move selected AppImages to Trash?"),
            Some(
                "The selected AppImage files will be moved to Trash. Their Castor desktop entries and icons will be removed. Close running AppImages before continuing.",
            ),
        );
        dialog.set_modal(true);
        let delete_snapshots =
            gtk::CheckButton::with_label("Also delete saved and rollback snapshots");
        delete_snapshots.set_active(true);
        delete_snapshots.set_margin_top(12);
        dialog.set_extra_child(Some(&delete_snapshots));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("remove", "Move to Trash");
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("cancel"));

        let weak = Rc::downgrade(self);
        let checkbox_for_response = delete_snapshots.clone();
        dialog.connect_response(None, move |dialog, dialog_response| {
            let delete_snapshots = checkbox_for_response.is_active();
            dialog.close();
            if dialog_response != "remove" {
                return;
            }
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.begin_appimage_busy("Moving selected AppImages to Trash…") {
                return;
            }
            let paths = paths.clone();
            let sender = ui.sender.clone();
            thread::spawn(move || {
                let result = appimages::remove_appimages(&paths, delete_snapshots)
                    .map(|removed| format!("Removed {} AppImage(s)", removed.len()));
                let _ = sender.send(Event::AppImageOperation {
                    operation: AppImageOperation::Remove,
                    result,
                });
            });
        });
        dialog.present();
    }

    fn set_selected_appimages_paused(self: &Rc<Self>, paused: bool) {
        let paths = self.selected_appimage_paths();
        if paths.is_empty() {
            self.appimage_status_row
                .set_subtitle("Select one or more AppImages first");
            return;
        }
        let message = if paused {
            "Pausing automatic updates for selected AppImages…"
        } else {
            "Resuming automatic updates for selected AppImages…"
        };
        if !self.begin_appimage_busy(message) {
            return;
        }
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = appimages::set_paused(&paths, paused).map(|_| {
                if paused {
                    "Automatic updates paused".to_string()
                } else {
                    "Automatic updates resumed".to_string()
                }
            });
            let _ = sender.send(Event::AppImageOperation {
                operation: if paused {
                    AppImageOperation::Pause
                } else {
                    AppImageOperation::Resume
                },
                result,
            });
        });
    }

    fn prompt_appimage_restore(self: &Rc<Self>, saved: bool) {
        let paths = self.selected_appimage_paths();
        if paths.is_empty() {
            self.appimage_status_row
                .set_subtitle("Select one or more AppImages first");
            return;
        }
        if self.appimage_busy.get() {
            return;
        }
        let (heading, body, action_id, action_label, busy_message, operation) = if saved {
            (
                "Restore saved AppImage snapshots?",
                "Castor will replace each selected AppImage with its saved snapshot. Close running AppImages before continuing.",
                "restore",
                "Restore",
                "Restoring saved AppImage snapshots…",
                AppImageOperation::RestoreSaved,
            )
        } else {
            (
                "Roll back selected AppImages?",
                "Castor will replace each selected AppImage with its previous-version snapshot. Close running AppImages before continuing.",
                "rollback",
                "Roll Back",
                "Rolling back selected AppImages…",
                AppImageOperation::Rollback,
            )
        };
        let dialog = adw::MessageDialog::new(Some(&self.window), Some(heading), Some(body));
        dialog.set_modal(true);
        let pause =
            gtk::CheckButton::with_label("Pause automatic updates until I manually update them");
        pause.set_active(true);
        pause.set_margin_top(12);
        dialog.set_extra_child(Some(&pause));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response(action_id, action_label);
        dialog.set_response_appearance(action_id, adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("cancel"));

        let weak = Rc::downgrade(self);
        let pause_for_response = pause.clone();
        let response_id = action_id.to_string();
        dialog.connect_response(None, move |dialog, response| {
            let pause_updates = pause_for_response.is_active();
            dialog.close();
            if response != response_id {
                return;
            }
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.begin_appimage_busy(busy_message) {
                return;
            }
            let paths = paths.clone();
            let sender = ui.sender.clone();
            thread::spawn(move || {
                let result = if saved {
                    appimages::restore_saved_snapshots(&paths, pause_updates)
                        .map(|restored| format!("Restored {} AppImage(s)", restored.len()))
                } else {
                    appimages::rollback_appimages(&paths, pause_updates)
                        .map(|rolled_back| format!("Rolled back {} AppImage(s)", rolled_back.len()))
                };
                let _ = sender.send(Event::AppImageOperation { operation, result });
            });
        });
        dialog.present();
    }

    fn choose_appimage_file(self: &Rc<Self>) {
        if self.appimage_busy.get() {
            return;
        }
        let chooser = gtk::FileDialog::new();
        chooser.set_title("Install AppImage");
        chooser.set_modal(true);
        let weak = Rc::downgrade(self);
        chooser.open(
            Some(&self.window),
            None::<&gio::Cancellable>,
            move |result| {
                let Ok(file) = result else {
                    return;
                };
                let Some(path) = file.path() else {
                    return;
                };
                if let Some(ui) = weak.upgrade() {
                    ui.start_appimage_install(vec![path]);
                }
            },
        );
    }

    fn start_appimage_install(self: &Rc<Self>, paths: Vec<PathBuf>) {
        if paths.is_empty() || !self.begin_appimage_busy("Installing AppImage…") {
            return;
        }
        let sender = self.sender.clone();
        thread::spawn(move || {
            let mut installed = Vec::new();
            for path in &paths {
                match appimages::install_appimage(path) {
                    Ok(app) => installed.push(app.name),
                    Err(error) => {
                        let _ = sender.send(Event::AppImageOperation {
                            operation: AppImageOperation::Install,
                            result: Err(error),
                        });
                        return;
                    }
                }
            }
            let _ = sender.send(Event::AppImageOperation {
                operation: AppImageOperation::Install,
                result: Ok(format!("Installed {}", installed.join(", "))),
            });
        });
    }

    fn install_pending_appimage_files(self: &Rc<Self>) {
        if self.appimage_busy.get() {
            return;
        }
        let paths: Vec<PathBuf> =
            PENDING_APPIMAGE_FILES.with(|slot| slot.borrow_mut().drain(..).collect());
        if !paths.is_empty() {
            self.start_appimage_install(paths);
        }
    }

    fn queue_appimage_install(self: &Rc<Self>, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        PENDING_APPIMAGE_FILES.with(|slot| slot.borrow_mut().extend(paths));
        if let Some(row) = self.sidebar_list.row_at_index(3) {
            self.sidebar_list.select_row(Some(&row));
        }
        if self.appimage_busy.get() {
            self.appimage_status_row
                .set_subtitle("AppImage installation queued");
        } else {
            self.install_pending_appimage_files();
        }
    }

    fn finish_appimage_check(
        self: &Rc<Self>,
        result: Result<Vec<appimages::AppImageUpdate>, String>,
    ) {
        self.end_appimage_busy();
        match result {
            Ok(updates) => {
                let selected = self.selected_appimage_paths();
                self.appimage_pending_selection.replace(selected);
                let summary = if updates.is_empty() {
                    "No AppImage updates available".to_string()
                } else {
                    format!("{} AppImage update(s) available", updates.len())
                };
                self.appimage_status_row.set_subtitle(&summary);
                self.refresh();
            }
            Err(error) => {
                self.appimage_status_row
                    .set_subtitle(&format!("Update check failed: {error}"));
                if self.appimage_check_interactive.get() {
                    show_error(&self.window, "AppImage update check failed", &error);
                }
            }
        }
        self.install_pending_appimage_files();
    }

    fn finish_appimage_operation(
        self: &Rc<Self>,
        operation: AppImageOperation,
        result: Result<String, String>,
    ) {
        self.end_appimage_busy();
        match result {
            Ok(message) => {
                if operation == AppImageOperation::Snapshot {
                    let selected = self.selected_appimage_paths();
                    self.appimage_pending_selection.replace(selected);
                }
                self.appimage_status_row.set_subtitle(&message);
                self.refresh();
            }
            Err(error) => {
                let heading = match operation {
                    AppImageOperation::Install => "AppImage installation failed",
                    AppImageOperation::Update => "AppImage update failed",
                    AppImageOperation::Rollback => "AppImage rollback failed",
                    AppImageOperation::Snapshot => "AppImage snapshot failed",
                    AppImageOperation::RestoreSaved => "AppImage restore failed",
                    AppImageOperation::Remove => "AppImage removal failed",
                    AppImageOperation::Pause | AppImageOperation::Resume => {
                        "AppImage update policy failed"
                    }
                };
                self.appimage_status_row
                    .set_subtitle(&format!("Failed: {error}"));
                show_error(&self.window, heading, &error);
            }
        }
        self.install_pending_appimage_files();
    }

    fn begin_flatpak_busy(&self, message: &str) -> bool {
        if self.flatpak_busy.replace(true) {
            return false;
        }
        self.flatpak_menu_button.set_sensitive(false);
        self.flatpak_status_spinner.set_visible(true);
        self.flatpak_status_spinner.set_spinning(true);
        self.flatpak_status_row.set_subtitle(message);
        true
    }

    fn end_flatpak_busy(&self) {
        self.flatpak_busy.set(false);
        self.flatpak_menu_button.set_sensitive(true);
        self.flatpak_status_spinner.set_spinning(false);
        self.flatpak_status_spinner.set_visible(false);
    }

    fn start_flatpak_update_check(self: &Rc<Self>) {
        if !self.begin_flatpak_busy("Checking Flatpak updates…") {
            return;
        }
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = backend::check_flatpak_updates();
            let _ = sender.send(Event::FlatpakCheck(result));
        });
    }

    fn start_flatpak_update(self: &Rc<Self>) {
        if !self.begin_flatpak_busy("Updating Flatpaks…") {
            return;
        }
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = (|| {
                let updates = backend::check_flatpak_updates()?;
                let update_user = updates.iter().any(|update| update.installation == "user");
                let update_system = updates.iter().any(|update| update.installation == "system");
                if !update_user && !update_system {
                    return Ok("No Flatpak updates available".to_string());
                }
                let mut errors = Vec::new();
                if update_user {
                    if let Err(error) = backend::update_user_flatpaks() {
                        errors.push(format!("user installation: {error}"));
                    }
                }
                if update_system {
                    if let Err(error) = execute_privileged(
                        &OperationKind::FlatpakUpdate,
                        &["flatpak-update".to_string()],
                    ) {
                        errors.push(format!("system installation: {error}"));
                    }
                }
                if errors.is_empty() {
                    Ok("Flatpaks updated".to_string())
                } else {
                    Err(errors.join("; "))
                }
            })();
            let _ = sender.send(Event::FlatpakOperation(result));
        });
    }

    fn finish_flatpak_check(self: &Rc<Self>, result: Result<Vec<FlatpakUpdate>, String>) {
        self.end_flatpak_busy();
        match result {
            Ok(updates) => {
                let summary = if updates.is_empty() {
                    "No Flatpak updates available".to_string()
                } else {
                    format!("{} Flatpak update(s) available", updates.len())
                };
                self.flatpak_status_row.set_subtitle(&summary);
                self.apply_flatpak_updates(&updates);
            }
            Err(error) => {
                self.flatpak_status_row
                    .set_subtitle(&format!("Flatpak update check failed: {error}"));
                show_error(&self.window, "Flatpak update check failed", &error);
            }
        }
    }

    fn finish_flatpak_update(self: &Rc<Self>, result: Result<String, String>) {
        self.end_flatpak_busy();
        match result {
            Ok(message) => {
                self.flatpak_status_row.set_subtitle(&message);
                self.apply_flatpak_updates(&[]);
                self.refresh();
                self.start_flatpak_update_check();
            }
            Err(error) => {
                self.flatpak_status_row
                    .set_subtitle(&format!("Flatpak update failed: {error}"));
                show_error(&self.window, "Flatpak update failed", &error);
                self.refresh();
            }
        }
    }

    fn apply_flatpak_updates(&self, updates: &[FlatpakUpdate]) {
        clear_group_rows(&self.flatpak_updates_group, &self.flatpak_update_rows);
        if updates.is_empty() {
            self.flatpak_updates_group.set_visible(false);
            return;
        }
        self.flatpak_updates_group.set_visible(true);
        for update in updates {
            let mut parts = Vec::new();
            if !update.id.is_empty() {
                parts.push(update.id.clone());
            }
            if !update.version.is_empty() {
                parts.push(format!("Version {}", update.version));
            }
            if !update.branch.is_empty() {
                parts.push(update.branch.clone());
            }
            if !update.origin.is_empty() {
                parts.push(update.origin.clone());
            }
            if !update.installation.is_empty() {
                parts.push(update.installation.clone());
            }
            let title = if update.name.is_empty() {
                &update.id
            } else {
                &update.name
            };
            let row = action_row(title, &parts.join(" · "));
            self.flatpak_updates_group.add(&row);
            self.flatpak_update_rows.borrow_mut().push(row);
        }
    }

    fn handle_event(self: &Rc<Self>, event: Event) {
        match event {
            Event::Inventory(inventory) => self.apply_inventory(inventory),
            Event::Update(result) => self.apply_update(result),
            Event::OperationFinished { operation, result } => {
                self.finish_operation(operation, result);
            }
            Event::AppImageCheck(result) => self.finish_appimage_check(result),
            Event::AppImageOperation { operation, result } => {
                self.finish_appimage_operation(operation, result);
            }
            Event::FlatpakCheck(result) => self.finish_flatpak_check(result),
            Event::FlatpakOperation(result) => self.finish_flatpak_update(result),
        }
    }

    fn apply_update(&self, result: Result<UpdateCheck, String>) {
        self.checking.set(false);
        self.update_spinner.set_spinning(false);
        self.update_spinner.set_visible(false);

        match result {
            Ok(check) if check.available => {
                self.update_available.set(!self.staged_update.get());
                let mut details = Vec::new();
                if let Some(size) = check.size {
                    details.push(format!("Download size {size}"));
                }
                if let Some(layers) = check.layers {
                    details.push(format!("{layers} layers"));
                }
                let subtitle = if details.is_empty() {
                    "An image update is available.".to_string()
                } else {
                    details.join(" · ")
                };
                if self.staged_update.get() {
                    self.update_status_row.set_title("System update");
                    self.update_status_row
                        .set_subtitle("Update staged — applies on next start");
                } else {
                    self.update_status_row.set_title("Update available");
                    self.update_status_row.set_subtitle(&subtitle);
                }
            }
            Ok(_) => {
                self.update_available.set(false);
                if self.staged_update.get() {
                    self.update_status_row.set_title("System update");
                    self.update_status_row
                        .set_subtitle("Update staged — applies on next start");
                } else {
                    self.update_status_row.set_title("Status");
                    self.update_status_row.set_subtitle("Up to date");
                }
            }
            Err(error) => {
                self.update_available.set(false);
                self.update_status_row.set_title("Status");
                self.update_status_row
                    .set_subtitle(&format!("Could not check for updates: {error}"));
            }
        }
        self.refresh_update_action_button();
    }

    fn refresh_update_action_button(&self) {
        let visible = self.update_available.get()
            && !self.staged_update.get()
            && !self.operation_busy.get()
            && !self.checking.get();
        self.update_action_button.set_visible(visible);
    }

    fn prompt_stage_update(self: &Rc<Self>) {
        if self.operation_busy.get() || !self.update_available.get() || self.staged_update.get() {
            return;
        }

        let weak = Rc::downgrade(self);
        confirm_action(
            &self.window,
            "Download and stage update?",
            "Castor will request administrator authentication, download the available image update, and stage it. The update applies the next time the computer starts, whether you restart or power off. You will choose when to restart.",
            "Download & Stage",
            "stage-update",
            adw::ResponseAppearance::Suggested,
            move || {
                if let Some(ui) = weak.upgrade() {
                    ui.start_operation(
                        OperationKind::StageUpdate,
                        vec!["stage-update".to_string()],
                    );
                    ui.show_stage_progress_dialog();
                }
            },
            || {},
        );
    }

    fn prompt_reboot(self: &Rc<Self>) {
        if self.operation_busy.get() || !self.staged_update.get() {
            return;
        }

        let weak = Rc::downgrade(self);
        confirm_action(
            &self.window,
            "Restart and update?",
            "Restarting now will apply the staged system update. Save your work before continuing.",
            "Restart & Update",
            "restart-update",
            adw::ResponseAppearance::Destructive,
            move || {
                if let Some(ui) = weak.upgrade() {
                    ui.start_operation(OperationKind::Reboot, vec!["reboot".to_string()]);
                }
            },
            || {},
        );
    }

    fn handle_policy_selection(self: &Rc<Self>, selected: u32) {
        if self.suppress_policy_change.get() || self.operation_busy.get() {
            return;
        }
        let Some(policy) = policy_from_index(selected) else {
            self.reset_policy_row();
            return;
        };
        if *self.current_policy.borrow() == policy {
            return;
        }

        if policy == "apply" {
            let weak = Rc::downgrade(self);
            let cancel_weak = Rc::downgrade(self);
            confirm_action(
                &self.window,
                "Enable automatic reboots?",
                "With this policy, rpm-ostreed downloads and stages updates and restarts automatically. Unsaved work may be lost during a scheduled restart.",
                "Enable Automatic Reboots",
                "enable-apply",
                adw::ResponseAppearance::Destructive,
                move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.start_operation(
                            OperationKind::SetAutoPolicy("apply".to_string()),
                            vec!["set-auto-policy".to_string(), "apply".to_string()],
                        );
                    }
                },
                move || {
                    if let Some(ui) = cancel_weak.upgrade() {
                        ui.reset_policy_row();
                    }
                },
            );
            return;
        }

        let policy = policy.to_string();
        self.start_operation(
            OperationKind::SetAutoPolicy(policy.clone()),
            vec!["set-auto-policy".to_string(), policy],
        );
    }

    fn reset_policy_row(&self) {
        self.suppress_policy_change.set(true);
        let policy = self.current_policy.borrow().clone();
        self.auto_policy_row.set_selected(policy_index(&policy));
        self.suppress_policy_change.set(false);
        self.auto_policy_row
            .set_sensitive(!self.operation_busy.get());
    }

    fn start_operation(&self, operation: OperationKind, arguments: Vec<String>) {
        if self.operation_busy.replace(true) {
            return;
        }

        self.auto_policy_row.set_sensitive(false);
        self.refresh_update_action_button();

        match &operation {
            OperationKind::StageUpdate => {
                self.update_status_row.set_title("System update");
                self.update_status_row
                    .set_subtitle("Downloading and staging…");
                self.update_spinner.set_visible(true);
                self.update_spinner.set_spinning(true);
            }
            OperationKind::Reboot => {
                self.update_status_row.set_title("System update");
                self.update_status_row
                    .set_subtitle("Restarting to apply update…");
                self.update_spinner.set_visible(true);
                self.update_spinner.set_spinning(true);
            }
            OperationKind::SetAutoPolicy(_) => {
                self.auto_timer_row
                    .set_subtitle("Applying automatic upgrade policy…");
            }
            OperationKind::FlatpakUpdate => {}
        }

        let sender = self.sender.clone();
        let operation_for_call = operation.clone();
        thread::spawn(move || {
            let result = execute_privileged(&operation_for_call, &arguments);
            let _ = sender.send(Event::OperationFinished { operation, result });
        });
    }

    fn finish_operation(self: &Rc<Self>, operation: OperationKind, result: Result<(), String>) {
        self.operation_busy.set(false);
        self.auto_policy_row.set_sensitive(true);
        self.close_stage_progress_dialog();

        match &operation {
            OperationKind::StageUpdate | OperationKind::Reboot => {
                self.update_spinner.set_spinning(false);
                self.update_spinner.set_visible(false);
            }
            OperationKind::SetAutoPolicy(_) => {
                self.auto_timer_row
                    .set_subtitle(&timer_state_label(&self.current_timer.borrow()));
            }
            OperationKind::FlatpakUpdate => {}
        }

        match result {
            Ok(()) => match operation {
                OperationKind::StageUpdate => {
                    self.staged_update.set(true);
                    self.update_available.set(false);
                    self.updates_banner.set_revealed(true);
                    self.update_status_row.set_title("System update");
                    self.update_status_row
                        .set_subtitle("Update staged — applies on next start");
                    self.refresh_update_action_button();
                    self.refresh();
                    self.show_stage_ready_dialog();
                }
                OperationKind::Reboot => {}
                OperationKind::SetAutoPolicy(policy) => {
                    self.current_policy.replace(policy);
                    self.refresh();
                }
                OperationKind::FlatpakUpdate => {}
            },
            Err(error) => {
                match &operation {
                    OperationKind::SetAutoPolicy(_) => {
                        self.reset_policy_row();
                    }
                    OperationKind::StageUpdate | OperationKind::Reboot => {
                        self.refresh();
                    }
                    OperationKind::FlatpakUpdate => {}
                }
                self.refresh_update_action_button();
                show_error(&self.window, "System update failed", &error);
            }
        }
    }

    fn show_stage_progress_dialog(self: &Rc<Self>) {
        if self.stage_progress_dialog.borrow().is_some() {
            return;
        }

        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some("Update in progress"),
            Some(
                "Castor is downloading and staging the system update. This can take several minutes. Keep the computer on until it finishes. Other applications can keep running.",
            ),
        );
        dialog.set_modal(true);
        let spinner = gtk::Spinner::new();
        spinner.set_spinning(true);
        spinner.set_size_request(24, 24);
        spinner.set_halign(gtk::Align::Center);
        spinner.set_margin_top(12);
        dialog.set_extra_child(Some(&spinner));
        dialog.add_response("hide", "Hide");
        dialog.set_close_response("hide");
        dialog.set_default_response(Some("hide"));

        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |dialog: &adw::MessageDialog, _| {
            dialog.close();
            if let Some(ui) = weak.upgrade() {
                ui.stage_progress_dialog.replace(None);
            }
        });
        dialog.present();
        self.stage_progress_dialog.replace(Some(dialog));
    }

    fn close_stage_progress_dialog(&self) {
        if let Some(dialog) = self.stage_progress_dialog.borrow_mut().take() {
            dialog.close();
        }
    }

    fn show_stage_ready_dialog(self: &Rc<Self>) {
        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some("Update ready"),
            Some(
                "The update is downloaded and staged. Restart now, or shut down normally when you are done; the update will be applied the next time the computer starts. Save your work before restarting.",
            ),
        );
        dialog.set_modal(true);
        dialog.add_response("later", "Later");
        dialog.add_response("restart", "Restart & Update");
        dialog.set_response_appearance("restart", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("later");
        dialog.set_default_response(Some("later"));

        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |dialog: &adw::MessageDialog, response| {
            dialog.close();
            if response != "restart" {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                ui.start_operation(OperationKind::Reboot, vec!["reboot".to_string()]);
            }
        });
        self.window.present();
        dialog.present();
    }

    fn apply_inventory(&self, inventory: Inventory) {
        let booted = inventory
            .deployments
            .iter()
            .find(|deployment| deployment.booted)
            .or_else(|| inventory.deployments.first());

        let image_ref = booted
            .map(Deployment::image_display)
            .unwrap_or_else(|| "Unavailable".to_string());
        let version = booted
            .map(|deployment| deployment.version.clone())
            .unwrap_or_else(|| "Unavailable".to_string());
        let checksum = booted
            .map(|deployment| deployment.checksum.clone())
            .filter(|checksum| !checksum.is_empty())
            .unwrap_or_else(|| "Unavailable".to_string());
        let state = deployment_state(&inventory.deployments);
        let automatic =
            automatic_update_subtitle(&inventory.auto_update_policy, &inventory.auto_update_timer);
        let staged = inventory
            .deployments
            .iter()
            .any(|deployment| deployment.staged);
        self.staged_update.set(staged);
        self.updates_banner.set_revealed(staged);
        if staged {
            self.update_available.set(false);
            if !self.checking.get() {
                self.update_status_row.set_title("System update");
                self.update_status_row
                    .set_subtitle("Update staged — applies on next start");
            }
        }

        self.current_policy
            .replace(inventory.auto_update_policy.clone());
        self.current_timer
            .replace(inventory.auto_update_timer.clone());
        self.suppress_policy_change.set(true);
        self.auto_policy_row
            .set_selected(policy_index(&inventory.auto_update_policy));
        self.suppress_policy_change.set(false);
        self.auto_policy_row
            .set_sensitive(!self.operation_busy.get());
        self.auto_timer_row
            .set_subtitle(&timer_state_label(&inventory.auto_update_timer));

        if let Some(error) = &inventory.image_error {
            let message = format!("Unavailable: {error}");
            self.update_image_row.set_subtitle(&message);
            self.update_version_row.set_subtitle(&message);
            self.update_state_row.set_subtitle(&message);
            self.image_ref_row.set_subtitle(&message);
            self.image_version_row.set_subtitle(&message);
            self.image_digest_row.set_subtitle(&message);
            self.image_state_row.set_subtitle(&message);
        } else {
            self.update_image_row.set_subtitle(&image_ref);
            self.update_version_row.set_subtitle(&version);
            self.update_state_row.set_subtitle(state);
            self.image_ref_row.set_subtitle(&image_ref);
            self.image_version_row.set_subtitle(&version);
            self.image_digest_row.set_subtitle(&checksum);
            self.image_state_row.set_subtitle(state);
        }

        self.image_auto_update_row.set_subtitle(&automatic);
        self.refresh_update_action_button();

        clear_group_rows(&self.deployment_group, &self.deployment_rows);
        if inventory.deployments.is_empty() {
            let row = action_row(
                "No deployments",
                "rpm-ostree did not report any deployments.",
            );
            self.deployment_group.add(&row);
            self.deployment_rows.borrow_mut().push(row);
        } else {
            for deployment in &inventory.deployments {
                let subtitle = if let Some(date) = format_timestamp(deployment.timestamp) {
                    format!(
                        "{} · {} · {}",
                        deployment.version,
                        deployment.image_display(),
                        date
                    )
                } else {
                    format!("{} · {}", deployment.version, deployment.image_display())
                };
                let row = action_row(deployment.title(), &subtitle);
                self.deployment_group.add(&row);
                self.deployment_rows.borrow_mut().push(row);
            }
        }

        clear_group_rows(&self.layered_group, &self.layered_rows);
        if let Some(deployment) = booted {
            let layered = deployment.layered_packages();
            let layered_text = if layered.is_empty() {
                "None".to_string()
            } else {
                layered.join(", ")
            };
            let removals_text = if deployment.base_removals.is_empty() {
                "None".to_string()
            } else {
                deployment.base_removals.join(", ")
            };
            let layered_row = action_row("Layered packages", &layered_text);
            let removals_row = action_row("Base removals", &removals_text);
            self.layered_group.add(&layered_row);
            self.layered_rows.borrow_mut().push(layered_row);
            self.layered_group.add(&removals_row);
            self.layered_rows.borrow_mut().push(removals_row);
        } else {
            let row = action_row("No local changes", "The booted deployment is unavailable.");
            self.layered_group.add(&row);
            self.layered_rows.borrow_mut().push(row);
        }

        self.apply_packages(&inventory);
        self.apply_flatpaks(&inventory);
        self.apply_appimages(&inventory);
    }

    fn apply_packages(&self, inventory: &Inventory) {
        let old_rows: Vec<PackageRow> = self.package_rows.borrow_mut().drain(..).collect();
        for old in old_rows {
            self.package_group.remove(&old.row);
        }

        if let Some(error) = &inventory.packages_error {
            self.package_group
                .set_description(Some(&format!("Could not read installed packages: {error}")));
            self.package_count.set_text("Package inventory unavailable");
            return;
        }

        let layered_count = inventory
            .packages
            .iter()
            .filter(|package| package.layered)
            .count();
        self.package_group.set_description(Some(&format!(
            "{} packages installed; {} layered for this deployment.",
            inventory.packages.len(),
            layered_count
        )));

        for package in &inventory.packages {
            let row = action_row(
                &package.name,
                &format!(
                    "{} · {} · {}",
                    package.version, package.arch, package.summary
                ),
            );
            if package.layered {
                let badge = gtk::Label::new(Some("Layered"));
                badge.add_css_class("caption");
                badge.add_css_class("accent");
                badge.set_valign(gtk::Align::Center);
                row.add_suffix(&badge);
            }
            self.package_group.add(&row);
            let haystack = format!(
                "{} {} {} {}",
                package.name,
                package.version,
                package.summary,
                if package.layered { "layered" } else { "" }
            )
            .to_lowercase();
            self.package_rows
                .borrow_mut()
                .push(PackageRow { row, haystack });
        }

        self.apply_package_filter();
    }

    fn apply_package_filter(&self) {
        let query = self.package_search.text().trim().to_lowercase();
        let rows = self.package_rows.borrow();
        let total = rows.len();
        let mut shown = 0usize;

        for item in rows.iter() {
            let visible = query.is_empty() || item.haystack.contains(&query);
            item.row.set_visible(visible);
            if visible {
                shown += 1;
            }
        }

        let text = if query.is_empty() {
            format!("{total} packages")
        } else {
            format!("{shown} of {total} packages")
        };
        self.package_count.set_text(&text);
    }

    fn apply_flatpaks(&self, inventory: &Inventory) {
        clear_group_rows(&self.flatpak_group, &self.flatpak_rows);

        if let Some(error) = &inventory.flatpaks_error {
            self.flatpak_group.set_description(Some(&format!(
                "Could not read Flatpak applications: {error}"
            )));
            return;
        }

        if inventory.flatpaks.is_empty() {
            self.flatpak_group
                .set_description(Some("No Flatpak applications are installed."));
            return;
        }

        self.flatpak_group.set_description(Some(&format!(
            "{} applications installed from configured remotes.",
            inventory.flatpaks.len()
        )));
        for app in &inventory.flatpaks {
            let row = flatpak_row(app);
            self.flatpak_group.add(&row);
            self.flatpak_rows.borrow_mut().push(row);
        }
    }

    fn apply_appimages(&self, inventory: &Inventory) {
        let old_rows: Vec<AppImageRow> = self.appimage_rows.borrow_mut().drain(..).collect();
        for old in old_rows {
            self.appimage_group.remove(&old.row);
        }

        if let Some(error) = &inventory.appimages_error {
            self.appimage_group
                .set_description(Some(&format!("Could not read AppImages: {error}")));
            return;
        }

        if inventory.appimages.is_empty() {
            self.appimage_group
                .set_description(Some("No AppImages are managed by Castor."));
            self.appimage_pending_selection.borrow_mut().clear();
            return;
        }
        self.appimage_group.set_description(Some(&format!(
            "{} AppImages managed by Castor. Select one or more for actions.",
            inventory.appimages.len()
        )));
        let pending = self.appimage_pending_selection.borrow().clone();
        for app in &inventory.appimages {
            let row = appimage_row(app);
            if pending.iter().any(|path| path == &app.path) {
                row.checkbox.set_active(true);
            }
            self.appimage_group.add(&row.row);
            self.appimage_rows.borrow_mut().push(row);
        }
        self.appimage_pending_selection.borrow_mut().clear();
    }
}

fn flatpak_row(app: &FlatpakApp) -> adw::ActionRow {
    let mut parts = Vec::new();
    if !app.id.is_empty() {
        parts.push(app.id.clone());
    }
    if !app.version.is_empty() {
        parts.push(format!("Version {}", app.version));
    }
    if !app.origin.is_empty() {
        parts.push(app.origin.clone());
    }
    if !app.installation.is_empty() {
        parts.push(app.installation.clone());
    }
    if !app.branch.is_empty() {
        parts.push(app.branch.clone());
    }
    let subtitle = if parts.is_empty() {
        "Installed Flatpak".to_string()
    } else {
        parts.join(" · ")
    };
    let title = if app.name.is_empty() {
        &app.id
    } else {
        &app.name
    };
    action_row(title, &subtitle)
}

fn appimage_row(app: &AppImage) -> AppImageRow {
    let mut parts = Vec::new();
    if let Some(version) = &app.current_version {
        parts.push(format!("Version {version}"));
    } else {
        parts.push("Version unknown".to_string());
    }
    if let Some(manager) = &app.manager {
        parts.push(manager.clone());
    } else {
        parts.push("No update source".to_string());
    }
    if let Some(version) = &app.available_version {
        parts.push(format!("Update available: {version}"));
    }
    if app.running {
        parts.push("Running".to_string());
    }
    if app.paused {
        parts.push("Updates paused".to_string());
    }
    if app.rollback_available {
        parts.push("Previous version available".to_string());
    }
    if app.saved_snapshot_available {
        if let Some(version) = &app.saved_snapshot_version {
            parts.push(format!("Saved snapshot {version}"));
        } else {
            parts.push("Saved snapshot available".to_string());
        }
    }

    let row = action_row(&app.name, &parts.join(" · "));
    if !app.path.is_empty() {
        row.set_tooltip_text(Some(&app.path));
    }
    let checkbox = gtk::CheckButton::new();
    checkbox.set_valign(gtk::Align::Center);
    checkbox.set_tooltip_text(Some("Select for AppImage actions"));
    let accessible_label = format!("Select {}", app.name);
    checkbox.update_property(&[gtk::accessible::Property::Label(&accessible_label)]);
    row.add_suffix(&checkbox);
    AppImageRow {
        row,
        checkbox,
        path: app.path.clone(),
    }
}

fn add_window_action(window: &adw::ApplicationWindow, name: &str, callback: impl Fn() + 'static) {
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| callback());
    window.add_action(&action);
}

fn confirm_action(
    parent: &adw::ApplicationWindow,
    heading: &str,
    body: &str,
    action_label: &str,
    action_id: &str,
    appearance: adw::ResponseAppearance,
    on_confirm: impl Fn() + 'static,
    on_cancel: impl Fn() + 'static,
) {
    let dialog = adw::MessageDialog::new(Some(parent), Some(heading), Some(body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response(action_id, action_label);
    dialog.set_response_appearance(action_id, appearance);
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));

    let confirm_id = action_id.to_string();
    dialog.connect_response(None, move |dialog, response| {
        dialog.close();
        if response == confirm_id {
            on_confirm();
        } else {
            on_cancel();
        }
    });
    dialog.present();
}

fn show_error(parent: &adw::ApplicationWindow, heading: &str, body: &str) {
    let dialog = adw::MessageDialog::new(Some(parent), Some(heading), Some(body));
    dialog.add_response("close", "Close");
    dialog.set_close_response("close");
    dialog.set_default_response(Some("close"));
    dialog.present();
}

fn helper_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("CASTOR_HELPER") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "CASTOR_HELPER points to a missing file: {}",
            path.display()
        ));
    }

    let mut candidates = Vec::new();
    if let Ok(executable) = std::env::current_exe() {
        candidates.push(executable.with_file_name("castor-helper"));
    }
    candidates.push(PathBuf::from("/usr/libexec/castor-helper"));
    candidates.push(PathBuf::from("/usr/bin/castor-helper"));

    for candidate in candidates {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    Err("castor-helper was not found; run `cargo build` or install the helper package".to_string())
}

fn execute_helper(helper: &Path, arguments: &[String]) -> Result<(), String> {
    let output = Command::new("pkexec")
        .arg(helper)
        .args(arguments)
        .output()
        .map_err(|error| format!("could not run pkexec: {error}"))?;

    if output.status.success() {
        return Ok(());
    }

    let code = output.status.code();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        "no error output".to_string()
    };

    let message = match code {
        Some(126) => "Administrator authentication was canceled.".to_string(),
        Some(127) => format!("Administrator authorization failed: {detail}"),
        Some(code) => format!("castor-helper exited with status {code}: {detail}"),
        None => "castor-helper was terminated by a signal".to_string(),
    };
    Err(message)
}

fn use_dbus_helper() -> bool {
    if std::env::var_os("CASTOR_HELPER").is_some() {
        return false;
    }
    match std::env::var("CASTOR_HELPER_MODE").ok().as_deref() {
        Some("dbus") => true,
        Some("pkexec") => false,
        _ => Path::new(HELPER_DBUS_SERVICE_FILE).is_file(),
    }
}

fn execute_privileged(operation: &OperationKind, arguments: &[String]) -> Result<(), String> {
    if matches!(operation, OperationKind::Reboot) {
        return reboot_via_session();
    }

    if use_dbus_helper() {
        execute_dbus_operation(operation)
    } else {
        let helper = helper_path()?;
        execute_helper(&helper, arguments)
    }
}

fn reboot_via_session() -> Result<(), String> {
    let connection = zbus::blocking::Connection::system()
        .map_err(|error| format!("could not connect to the system bus: {error}"))?;

    connection
        .call_method(
            Some(LOGIN1_DBUS_NAME),
            LOGIN1_DBUS_PATH,
            Some(LOGIN1_DBUS_INTERFACE),
            "Reboot",
            &false,
        )
        .map(|_| ())
        .map_err(|error| {
            format!(
                "could not restart the computer: {}",
                format_dbus_error(error)
            )
        })
}

fn execute_dbus_operation(operation: &OperationKind) -> Result<(), String> {
    let connection = zbus::blocking::Connection::system()
        .map_err(|error| format!("could not connect to the system bus: {error}"))?;

    let reply = match operation {
        OperationKind::StageUpdate => connection.call_method(
            Some(HELPER_DBUS_NAME),
            HELPER_DBUS_PATH,
            Some(HELPER_DBUS_INTERFACE),
            "StageUpdate",
            &(),
        ),
        OperationKind::Reboot => connection.call_method(
            Some(HELPER_DBUS_NAME),
            HELPER_DBUS_PATH,
            Some(HELPER_DBUS_INTERFACE),
            "Reboot",
            &(),
        ),
        OperationKind::SetAutoPolicy(policy) => connection.call_method(
            Some(HELPER_DBUS_NAME),
            HELPER_DBUS_PATH,
            Some(HELPER_DBUS_INTERFACE),
            "SetAutomaticPolicy",
            &policy.as_str(),
        ),
        OperationKind::FlatpakUpdate => connection.call_method(
            Some(HELPER_DBUS_NAME),
            HELPER_DBUS_PATH,
            Some(HELPER_DBUS_INTERFACE),
            "UpdateFlatpaks",
            &(),
        ),
    };

    reply.map(|_| ()).map_err(format_dbus_error)
}

fn format_dbus_error(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, Some(detail), _) => format!("{detail} ({name})"),
        zbus::Error::MethodError(name, None, _) => format!("D-Bus error {name}"),
        other => other.to_string(),
    }
}

fn show_about(parent: &adw::ApplicationWindow) {
    let has_app_icon = gtk::gdk::Display::default()
        .map(|display| gtk::IconTheme::for_display(&display).has_icon("org.siriusos.Castor"))
        .unwrap_or(false);
    let icon_name = if has_app_icon {
        "org.siriusos.Castor"
    } else {
        "application-x-executable"
    };
    let about = adw::AboutWindow::new();
    about.set_transient_for(Some(parent));
    about.set_modal(true);
    about.set_application_name(APP_NAME);
    about.set_application_icon(icon_name);
    about.set_developer_name("Sirius OS");
    about.set_version(env!("CARGO_PKG_VERSION"));
    about.set_comments("Software Management for Sirius OS.");
    about.set_website("https://github.com/jonathonp3/sirius-os-software");
    about.add_link(
        "Source code",
        "https://github.com/jonathonp3/sirius-os-software",
    );
    about.present();
}

#[cfg(test)]
mod theme_overlay_tests {
    use super::{bundled_theme, find_theme_directory_overlay_in};
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "castor-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn bundled_overlays_cover_supported_themes() {
        for theme in [
            "Sweet",
            "Sweet-Ambar",
            "Sweet-Ambar-Blue",
            "Sweet-Ambar-Blue-Dark",
            "Sweet-Dark",
            "Sweet-mars",
            "Space-dark",
        ] {
            assert!(bundled_theme(theme, true).is_some(), "{theme} dark");
        }
        assert!(bundled_theme("Sweet", false).is_some());
        assert!(bundled_theme("Space-dark", false).is_some());
        assert!(bundled_theme("Not-A-Theme", true).is_none());
    }

    #[test]
    fn theme_directory_overlay_prefers_requested_mode() {
        let root = temp_dir("overlays");
        let overlay_dir = root.join("themes/Sweet-Test/libadwaita");
        std::fs::create_dir_all(&overlay_dir).unwrap();
        let dark = overlay_dir.join("dark.css");
        let light = overlay_dir.join("light.css");
        std::fs::write(&dark, "/* dark */").unwrap();
        std::fs::write(&light, "/* light */").unwrap();
        let theme_dirs = vec![root.join("themes")];

        assert_eq!(
            find_theme_directory_overlay_in(&theme_dirs, "Sweet-Test", true),
            Some(dark.clone())
        );
        assert_eq!(
            find_theme_directory_overlay_in(&theme_dirs, "Sweet-Test", false),
            Some(light)
        );
        std::fs::remove_file(overlay_dir.join("light.css")).unwrap();
        assert_eq!(
            find_theme_directory_overlay_in(&theme_dirs, "Sweet-Test", false),
            Some(dark)
        );
        assert!(find_theme_directory_overlay_in(&theme_dirs, "../Sweet-Test", false).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod appimage_drop_tests {
    use super::{dropped_appimages_from_file_list, dropped_appimages_from_text};
    use gtk4::gio;
    use gtk4::glib;
    use gtk4::prelude::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "castor-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn appimage_drop_payloads_keep_only_appimages() {
        let root = temp_dir("drop");
        let appimage = root.join("Demo.AppImage");
        let text = root.join("notes.txt");
        std::fs::write(&appimage, b"appimage").unwrap();
        std::fs::write(&text, b"text").unwrap();
        let uri = gio::File::for_path(&appimage).uri().to_string();

        let text_value = glib::Value::from(format!("{uri}\r\n{}\r\n", text.to_string_lossy()));
        assert_eq!(
            dropped_appimages_from_text(&text_value),
            vec![appimage.clone()]
        );

        let file_list = gtk4::gdk::FileList::from_array(&[
            gio::File::for_path(&appimage),
            gio::File::for_path(&text),
        ]);
        let file_list_value = glib::Value::from(file_list);
        assert_eq!(
            dropped_appimages_from_file_list(&file_list_value),
            vec![appimage]
        );

        let plain_text = glib::Value::from("not a file".to_string());
        assert!(dropped_appimages_from_text(&plain_text).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
