mod backend;

use std::cell::RefCell;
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

use backend::{AppImage, Deployment, FlatpakApp, Inventory, UpdateCheck};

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

thread_local! {
    static CURRENT_UI: RefCell<Option<Rc<Ui>>> = const { RefCell::new(None) };
}

enum Event {
    Inventory(Inventory),
    Update(Result<UpdateCheck, String>),
}

struct PackageRow {
    row: adw::ActionRow,
    haystack: String,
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
    auto_update_row: adw::ActionRow,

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

    appimage_group: adw::PreferencesGroup,
    appimage_rows: RefCell<Vec<adw::ActionRow>>,
}

fn main() -> glib::ExitCode {
    if std::env::args().any(|argument| argument == "--version") {
        println!("castor {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }

    let application = adw::Application::builder().application_id(APP_ID).build();
    application.connect_activate(activate);
    application.run()
}

fn activate(application: &adw::Application) {
    if let Some(ui) = CURRENT_UI.with(|slot| slot.borrow().clone()) {
        ui.window.present();
        return;
    }

    let ui = Ui::new(application);
    ui.window.present();
    CURRENT_UI.with(|slot| *slot.borrow_mut() = Some(ui));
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

fn deployment_state(deployments: &[Deployment]) -> &'static str {
    if deployments.iter().any(|deployment| deployment.staged) {
        "Update staged — restart required"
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
        let updates_page = adw::PreferencesPage::new();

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
        updates_page.add(&image_group);

        let update_group = adw::PreferencesGroup::new();
        update_group.set_title("System update");
        update_group.set_description(Some(
            "A check only reads available update metadata; it does not download or install.",
        ));
        let update_status_row = action_row("Status", "Checking for updates…");
        let update_spinner = gtk::Spinner::new();
        update_spinner.set_valign(gtk::Align::Center);
        update_spinner.set_size_request(16, 16);
        update_spinner.set_visible(false);
        update_status_row.add_suffix(&update_spinner);
        update_group.add(&update_status_row);
        updates_page.add(&update_group);

        let automatic_group = adw::PreferencesGroup::new();
        automatic_group.set_title("Automatic upgrades");
        automatic_group.set_description(Some(
            "Configured by rpm-ostreed. This prototype only displays the current policy.",
        ));
        let auto_update_row = action_row("Current policy", "Loading…");
        automatic_group.add(&auto_update_row);
        updates_page.add(&automatic_group);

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
        flatpaks_page.add(&flatpak_group);
        let flatpak_rows = RefCell::new(Vec::<adw::ActionRow>::new());

        // AppImages page
        let appimages_page = adw::PreferencesPage::new();
        let appimage_group = adw::PreferencesGroup::new();
        appimage_group.set_title("Installed AppImages");
        appimage_group.set_description(Some("Loading Gear Lever data…"));
        appimages_page.add(&appimage_group);
        let appimage_rows = RefCell::new(Vec::<adw::ActionRow>::new());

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
            auto_update_row,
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
            appimage_group,
            appimage_rows,
        });

        ui.wire(application);
        ui.start_event_loop(receiver);
        ui.refresh();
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
        add_window_action(&self.window, "refresh", move || {
            if let Some(ui) = weak.upgrade() {
                ui.refresh();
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

    fn handle_event(&self, event: Event) {
        match event {
            Event::Inventory(inventory) => self.apply_inventory(inventory),
            Event::Update(result) => self.apply_update(result),
        }
    }

    fn apply_update(&self, result: Result<UpdateCheck, String>) {
        self.update_spinner.set_spinning(false);
        self.update_spinner.set_visible(false);

        match result {
            Ok(check) if check.available => {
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
                self.update_status_row.set_title("Update available");
                self.update_status_row.set_subtitle(&subtitle);
            }
            Ok(_) => {
                self.update_status_row.set_title("Status");
                self.update_status_row.set_subtitle("Up to date");
            }
            Err(error) => {
                self.update_status_row.set_title("Status");
                self.update_status_row
                    .set_subtitle(&format!("Could not check for updates: {error}"));
            }
        }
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

        self.auto_update_row.set_subtitle(&automatic);
        self.image_auto_update_row.set_subtitle(&automatic);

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
        clear_group_rows(&self.appimage_group, &self.appimage_rows);

        if let Some(error) = &inventory.appimages_error {
            self.appimage_group
                .set_description(Some(&format!("Could not read Gear Lever data: {error}")));
            return;
        }

        if inventory.appimages.is_empty() {
            self.appimage_group
                .set_description(Some("No AppImages are registered with Gear Lever."));
            return;
        }

        let schema = inventory
            .gearlever_schema_version
            .map(|version| format!(" (JSON schema {version})"))
            .unwrap_or_default();
        self.appimage_group.set_description(Some(&format!(
            "{} AppImages registered with Gear Lever{schema}.",
            inventory.appimages.len()
        )));
        for app in &inventory.appimages {
            let row = appimage_row(app);
            self.appimage_group.add(&row);
            self.appimage_rows.borrow_mut().push(row);
        }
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

fn appimage_row(app: &AppImage) -> adw::ActionRow {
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

    let row = action_row(&app.name, &parts.join(" · "));
    if !app.path.is_empty() {
        row.set_tooltip_text(Some(&app.path));
    }
    row
}

fn add_window_action(window: &adw::ApplicationWindow, name: &str, callback: impl Fn() + 'static) {
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| callback());
    window.add_action(&action);
}

fn show_about(parent: &adw::ApplicationWindow) {
    let about = adw::AboutWindow::new();
    about.set_transient_for(Some(parent));
    about.set_modal(true);
    about.set_application_name(APP_NAME);
    about.set_application_icon("application-x-executable");
    about.set_developer_name("Sirius OS");
    about.set_version(env!("CARGO_PKG_VERSION"));
    about.set_comments("Read-only Software Management prototype for Sirius OS.");
    about.set_website("https://github.com/jonathonp3/sirius-os-software");
    about.add_link(
        "Source code",
        "https://github.com/jonathonp3/sirius-os-software",
    );
    about.present();
}
