use crate::{
    firmware::{ChooseChip, Family, Library, Record, Saved, Store},
    usb::{self, FlashEvent, Port, SerialCommand, SerialEvent},
};
use anyhow::Result;
use gtk::{gdk, gdk_pixbuf, gio, glib, prelude::*};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{Receiver, Sender, TryRecvError},
    time::{Duration, Instant},
};

const APP_ID: &str = "com.devicebreeder.Desktop";
const CONSOLE_LIMIT: i32 = 48_000;

pub fn run() -> glib::ExitCode {
    let application = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::empty());
    application.connect_activate(|app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        match Store::open().and_then(|store| Ui::new(app, store)) {
            Ok(ui) => Ui::start(&ui),
            Err(error) => {
                let dialog = gtk::MessageDialog::new(
                    None::<&gtk::Window>,
                    gtk::DialogFlags::empty(),
                    gtk::MessageType::Error,
                    gtk::ButtonsType::Close,
                    &format!("{error:#}"),
                );
                dialog.run();
                dialog.close();
            }
        }
    });
    application.run()
}

struct Monitor {
    commands: Sender<SerialCommand>,
    events: Receiver<SerialEvent>,
    pending: Vec<u8>,
    stopping: bool,
}

enum LibraryEvent {
    Imported(PathBuf, Result<Library>),
}

struct Ui {
    window: gtk::ApplicationWindow,
    stack: gtk::Stack,
    store: Store,
    library: Library,
    history: Vec<Record>,
    ports: Vec<Port>,
    seen: HashMap<String, Instant>,
    consumed: HashSet<String>,
    reset_suppression: Option<(Port, Instant)>,
    flash_port: Option<Port>,
    flash_events: Option<Receiver<FlashEvent>>,
    monitor: Option<Monitor>,
    library_events: Option<Receiver<LibraryEvent>>,
    dialog_open: bool,
    auto_enabled: bool,
    setting_auto: bool,
    syncing_ports: bool,
    refresh_at: Instant,
    firmware_card: gtk::Button,
    firmware_title: gtk::Label,
    firmware_info: gtk::Label,
    firmware_arrow: gtk::Label,
    flash_ports: gtk::ComboBoxText,
    monitor_ports: gtk::ComboBoxText,
    usb_status: gtk::Label,
    flash_status: gtk::Label,
    auto: gtk::Switch,
    manual_boot: gtk::CheckButton,
    flash_button: gtk::Button,
    progress: gtk::ProgressBar,
    history_rows: gtk::Box,
    clear_history: gtk::Button,
    connect: gtk::Button,
    baud: gtk::ComboBoxText,
    monitor_status: gtk::Label,
    console: gtk::TextView,
    serial_input: gtk::Entry,
    send: gtk::Button,
}

impl Ui {
    fn new(app: &gtk::Application, store: Store) -> Result<Rc<RefCell<Self>>> {
        let library = store.library()?;
        let history = store.history()?;
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("DeviceBreeder")
            .default_width(580)
            .default_height(720)
            .build();
        window.set_role(APP_ID);
        window.style_context().add_class("app");
        if let Ok(icon) = gdk_pixbuf::Pixbuf::from_read(std::io::Cursor::new(include_bytes!(
            "../assets/icon.png"
        ))) {
            window.set_icon(Some(&icon));
        }
        let css = gtk::CssProvider::new();
        css.load_from_data(include_bytes!("../assets/style.css"))?;
        gtk::StyleContext::add_provider_for_screen(
            &gdk::Screen::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let root = column(14);
        root.set_border_width(18);
        window.add(&root);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        if let Ok(logo) = gdk_pixbuf::Pixbuf::from_stream_at_scale(
            &gio::MemoryInputStream::from_bytes(&glib::Bytes::from_static(include_bytes!(
                "../assets/icon.png"
            ))),
            48,
            48,
            true,
            gio::Cancellable::NONE,
        ) {
            header.pack_start(&gtk::Image::from_pixbuf(Some(&logo)), false, false, 0);
        }
        header.pack_start(&label("DeviceBreeder", "title"), true, true, 0);
        root.pack_start(&header, false, false, 0);

        let stack = gtk::Stack::new();
        let switcher = gtk::StackSwitcher::new();
        switcher.set_stack(Some(&stack));
        switcher.set_halign(gtk::Align::Fill);
        switcher.style_context().add_class("tabs");
        root.pack_start(&switcher, false, false, 0);
        root.pack_start(&stack, true, true, 0);

        let flash_page = column(12);
        let flash_scroll = scroll(&flash_page);
        flash_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        stack.add_titled(&flash_scroll, "flash", "Flash");

        let firmware_card = gtk::Button::new();
        firmware_card.style_context().add_class("card-button");
        firmware_card.set_tooltip_text(Some("Open firmware library"));
        let firmware_body = column(5);
        firmware_body.pack_start(&label("Firmware", "section"), false, false, 0);
        let firmware_title = label("", "package");
        let firmware_info = label("", "muted");
        firmware_body.pack_start(&firmware_title, false, false, 0);
        firmware_body.pack_start(&firmware_info, false, false, 0);
        let firmware_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        firmware_row.pack_start(&firmware_body, true, true, 0);
        let firmware_arrow = label("", "arrow");
        firmware_row.pack_end(&firmware_arrow, false, false, 0);
        firmware_card.add(&firmware_row);
        flash_page.pack_start(&firmware_card, false, false, 0);

        let connection = card("USB connection");
        let usb_status = label("", "muted");
        let flash_ports = gtk::ComboBoxText::new();
        connection.pack_start(&usb_status, false, false, 0);
        connection.pack_start(&flash_ports, false, false, 0);
        let auto_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let auto = gtk::Switch::new();
        auto.set_valign(gtk::Align::Center);
        auto_row.pack_start(&label("Auto-flash", ""), true, true, 0);
        auto_row.pack_end(&auto, false, false, 0);
        connection.pack_start(&auto_row, false, false, 0);
        let manual_boot = gtk::CheckButton::with_label("Manual bootloader");
        manual_boot.set_tooltip_text(Some(
            "Hold BOOT, tap EN/RESET, then release BOOT before flashing",
        ));
        connection.pack_start(&manual_boot, false, false, 0);
        let flash_button = gtk::Button::with_label("Flash once");
        flash_button.style_context().add_class("primary");
        connection.pack_start(&flash_button, false, false, 0);
        let progress = gtk::ProgressBar::new();
        connection.pack_start(&progress, false, false, 3);
        let flash_status = label(
            if library.active().is_some() {
                "Firmware ready"
            } else {
                "Waiting for firmware"
            },
            "",
        );
        connection.pack_start(&flash_status, false, false, 0);
        flash_page.pack_start(&connection, false, false, 0);
        let history_rows = column(8);
        history_rows.style_context().add_class("card");
        let history_heading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let clear_history = gtk::Button::with_label("Clear logs");
        history_heading.pack_start(&label("Device history", "section"), true, true, 0);
        history_heading.pack_end(&clear_history, false, false, 0);
        history_rows.pack_start(&history_heading, false, false, 0);
        flash_page.pack_start(&history_rows, false, false, 0);

        let monitor_page = column(10);
        stack.add_titled(&monitor_page, "monitor", "Serial Monitor");
        for child in switcher.children() {
            child.set_hexpand(true);
        }
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let monitor_ports = gtk::ComboBoxText::new();
        controls.pack_start(&monitor_ports, true, true, 0);
        let baud = gtk::ComboBoxText::new();
        for rate in [
            "9600", "19200", "38400", "57600", "115200", "230400", "460800", "921600",
        ] {
            baud.append(Some(rate), rate);
        }
        baud.set_active_id(Some("115200"));
        controls.pack_start(&baud, false, false, 0);
        let connect = gtk::Button::with_label("Connect");
        controls.pack_start(&connect, false, false, 0);
        let clear = gtk::Button::with_label("Clear");
        controls.pack_start(&clear, false, false, 0);
        monitor_page.pack_start(&controls, false, false, 0);
        let monitor_status = label("Connect a board to read serial output.", "muted");
        monitor_page.pack_start(&monitor_status, false, false, 0);
        let console = gtk::TextView::new();
        console.set_editable(false);
        console.set_cursor_visible(false);
        console.set_monospace(true);
        console.set_wrap_mode(gtk::WrapMode::WordChar);
        console.set_left_margin(12);
        console.set_right_margin(12);
        console.set_top_margin(10);
        console.style_context().add_class("console");
        let console_scroll = scroll(&console);
        console_scroll.set_min_content_height(180);
        monitor_page.pack_start(&console_scroll, true, true, 0);
        let input_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let serial_input = gtk::Entry::new();
        serial_input.set_placeholder_text(Some("Text to send"));
        let send = gtk::Button::with_label("Send");
        input_row.pack_start(&serial_input, true, true, 0);
        input_row.pack_start(&send, false, false, 0);
        monitor_page.pack_start(&input_row, false, false, 0);

        let ui = Rc::new(RefCell::new(Self {
            window,
            stack,
            store,
            library,
            history,
            ports: Vec::new(),
            seen: HashMap::new(),
            consumed: HashSet::new(),
            reset_suppression: None,
            flash_port: None,
            flash_events: None,
            monitor: None,
            library_events: None,
            dialog_open: false,
            auto_enabled: false,
            setting_auto: false,
            syncing_ports: false,
            refresh_at: Instant::now(),
            firmware_card,
            firmware_title,
            firmware_info,
            firmware_arrow,
            flash_ports,
            monitor_ports,
            usb_status,
            flash_status,
            auto,
            manual_boot,
            flash_button,
            progress,
            history_rows,
            clear_history,
            connect,
            baud,
            monitor_status,
            console,
            serial_input,
            send,
        }));
        ui.borrow().draw_history();
        connect_button(&clear, &ui, |ui| {
            ui.borrow().console.buffer().unwrap().set_text("");
            if let Some(monitor) = &mut ui.borrow_mut().monitor {
                monitor.pending.clear();
            }
        });
        Ok(ui)
    }

    fn start(this: &Rc<RefCell<Self>>) {
        let ui = this.borrow();
        connect_button(&ui.firmware_card, this, Self::open_library);
        connect_button(&ui.clear_history, this, Self::confirm_clear_history);
        connect_button(&ui.flash_button, this, |ui| {
            let mut ui = ui.borrow_mut();
            if let Some(port) = ui.selected_port(&ui.flash_ports) {
                let manual = ui.manual_boot.is_active();
                ui.start_flash(port, manual);
            }
        });
        connect_button(&ui.connect, this, |ui| ui.borrow_mut().toggle_monitor());
        connect_button(&ui.send, this, |ui| ui.borrow().send_serial());
        let weak = Rc::downgrade(this);
        ui.serial_input.connect_activate(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.borrow().send_serial();
            }
        });
        let weak = Rc::downgrade(this);
        ui.auto.connect_active_notify(move |control| {
            if let Some(ui) = weak.upgrade()
                && let Ok(mut ui) = ui.try_borrow_mut()
                && !ui.setting_auto
            {
                ui.auto_enabled = control.is_active();
                ui.manual_boot.set_active(false);
                if ui.auto_enabled {
                    ui.flash_status.set_text("Auto-flash ready");
                }
                ui.update_controls();
            }
        });
        let weak = Rc::downgrade(this);
        ui.stack.connect_visible_child_notify(move |stack| {
            if let Some(ui) = weak.upgrade()
                && let Ok(mut ui) = ui.try_borrow_mut()
            {
                if stack.visible_child_name().as_deref() == Some("flash") {
                    ui.stop_monitor();
                }
                ui.update_controls();
            }
        });
        for selector in [&ui.flash_ports, &ui.monitor_ports] {
            let weak = Rc::downgrade(this);
            selector.connect_changed(move |_| {
                if let Some(ui) = weak.upgrade()
                    && let Ok(ui) = ui.try_borrow()
                    && !ui.syncing_ports
                {
                    ui.update_controls();
                }
            });
        }
        let weak = Rc::downgrade(this);
        ui.window.connect_delete_event(move |_, _| {
            let Some(ui) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let ui = ui.borrow();
            if ui.flash_events.is_some() || ui.library_events.is_some() {
                ui.flash_status
                    .set_text("Wait for the current operation to finish before closing.");
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        ui.window.show_all();
        drop(ui);
        this.borrow_mut().refresh_ports();
        this.borrow().update_controls();
        let owned = Rc::clone(this);
        glib::timeout_add_local(Duration::from_millis(70), move || {
            if !owned.borrow().window.is_visible() {
                owned.borrow_mut().stop_monitor();
                return glib::ControlFlow::Break;
            }
            Self::tick(&owned);
            glib::ControlFlow::Continue
        });
    }

    fn tick(this: &Rc<RefCell<Self>>) {
        let mut ui = this.borrow_mut();
        if ui.refresh_at.elapsed() >= Duration::from_millis(350) {
            ui.refresh_ports();
        }
        ui.update_flash();
        ui.update_monitor();
        let library_result =
            ui.library_events
                .as_ref()
                .and_then(|events| match events.try_recv() {
                    Ok(event) => Some(event),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(LibraryEvent::Imported(
                        PathBuf::new(),
                        Err(anyhow::anyhow!("Firmware import ended unexpectedly")),
                    )),
                });
        if let Some(LibraryEvent::Imported(path, result)) = library_result {
            ui.library_events = None;
            match result {
                Ok(library) => {
                    ui.library = library;
                    ui.flash_status
                        .set_text("Firmware imported and selected. Auto-flash is off.");
                }
                Err(error) if error.is::<ChooseChip>() => {
                    ui.dialog_open = true;
                    drop(ui);
                    Self::choose_chip(this, path);
                    return;
                }
                Err(error) => ui
                    .flash_status
                    .set_text(&format!("Import failed. {error:#}")),
            }
            ui.update_controls();
        }
        ui.maybe_auto_flash();
    }

    fn refresh_ports(&mut self) {
        self.refresh_at = Instant::now();
        let ports = match usb::ports() {
            Ok(ports) => ports,
            Err(error) => {
                self.usb_status
                    .set_text(&format!("Could not read USB ports: {error:#}"));
                return;
            }
        };
        let previous: Vec<_> = self.ports.iter().map(Port::key).collect();
        let now: Vec<_> = ports.iter().map(Port::key).collect();
        let changed = previous != now;
        self.seen.retain(|key, _| now.contains(key));
        self.consumed.retain(|key| now.contains(key));
        for port in &ports {
            let key = port.key();
            self.seen.entry(key.clone()).or_insert_with(Instant::now);
            if let Some((old, until)) = &self.reset_suppression
                && Instant::now() < *until
                && old.same_board(port)
            {
                self.consumed.insert(key);
            }
        }
        self.ports = ports;
        if changed {
            self.syncing_ports = true;
            for combo in [&self.flash_ports, &self.monitor_ports] {
                let current = combo.active_id();
                combo.remove_all();
                for port in &self.ports {
                    let product = port.usb.product.as_deref().unwrap_or("USB serial");
                    combo.append(Some(&port.path), &format!("{} · {product}", port.path));
                }
                if !combo.set_active_id(current.as_deref()) && self.ports.len() == 1 {
                    combo.set_active(Some(0));
                }
            }
            self.syncing_ports = false;
        }
        let description = match self.ports.as_slice() {
            [] => "Connect an ESP32 or ESP32-S3 over USB",
            [_] => "USB serial connected",
            _ => "Multiple USB ports connected. Select a port to flash manually.",
        };
        if self.usb_status.text() != description {
            self.usb_status.set_text(description);
        }
        if changed {
            self.update_controls();
        }
    }

    fn selected_port(&self, selector: &gtk::ComboBoxText) -> Option<Port> {
        let selected = selector.active_id()?;
        self.ports
            .iter()
            .find(|port| port.path == selected)
            .cloned()
    }

    fn operation_busy(&self) -> bool {
        self.dialog_open || self.library_events.is_some() || self.flash_events.is_some()
    }

    fn maybe_auto_flash(&mut self) {
        if !self.auto_enabled
            || self.operation_busy()
            || self.monitor.is_some()
            || self.stack.visible_child_name().as_deref() != Some("flash")
        {
            return;
        }
        let [port] = self.ports.as_slice() else {
            return;
        };
        let key = port.key();
        if port.auto_supported()
            && !self.consumed.contains(&key)
            && self
                .seen
                .get(&key)
                .is_some_and(|seen| seen.elapsed() >= Duration::from_millis(650))
            && self.library.active().is_some()
        {
            self.start_flash(port.clone(), false);
        }
    }

    fn start_flash(&mut self, port: Port, manual: bool) {
        if self.operation_busy() || self.monitor.is_some() {
            return;
        }
        let Some(saved) = self.library.active().cloned() else {
            return;
        };
        self.consumed.insert(port.key());
        self.progress.set_fraction(0.0);
        self.flash_status.set_text("Connecting to bootloader…");
        self.flash_events = Some(usb::flash(self.store.clone(), saved, port.clone(), manual));
        self.flash_port = Some(port);
        self.update_controls();
    }

    fn update_flash(&mut self) {
        let Some(events) = &self.flash_events else {
            return;
        };
        loop {
            match events.try_recv() {
                Ok(FlashEvent::Progress(status, percent)) => {
                    self.flash_status.set_text(&status);
                    self.progress.set_fraction(percent.clamp(0.0, 1.0));
                }
                Ok(FlashEvent::Done(record, history)) => {
                    if record.completed {
                        self.progress.set_fraction(1.0);
                    }
                    if let Some(port) = self.flash_port.take() {
                        for attached in &self.ports {
                            if port.same_board(attached) {
                                self.consumed.insert(attached.key());
                            }
                        }
                        self.reset_suppression =
                            Some((port, Instant::now() + Duration::from_secs(2)));
                    }
                    let status = match history {
                        Ok(history) => {
                            self.history = history;
                            record.detail
                        }
                        Err(error) => {
                            format!("{} · Could not save history: {error:#}", record.detail)
                        }
                    };
                    self.flash_status.set_text(&status);
                    self.flash_events = None;
                    self.flash_button.set_label(if record.completed {
                        "Flash once"
                    } else {
                        "Retry"
                    });
                    self.draw_history();
                    self.update_controls();
                    return;
                }
                Ok(FlashEvent::Skipped) => {
                    self.flash_events = None;
                    if let Some(port) = self.flash_port.take() {
                        for attached in &self.ports {
                            if port.same_board(attached) {
                                self.consumed.insert(attached.key());
                            }
                        }
                    }
                    self.flash_button.set_label("Flash once");
                    self.flash_status.set_text(usb::ALREADY_LOGGED);
                    self.update_controls();
                    return;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.flash_events = None;
                    self.flash_port = None;
                    self.flash_status
                        .set_text("The flash operation ended unexpectedly.");
                    self.update_controls();
                    return;
                }
            }
        }
    }

    fn toggle_monitor(&mut self) {
        if self.monitor.is_some() {
            self.stop_monitor();
            return;
        }
        if self.operation_busy() {
            return;
        }
        let Some(port) = self.selected_port(&self.monitor_ports) else {
            return;
        };
        let baud = self
            .baud
            .active_id()
            .and_then(|value| value.parse().ok())
            .unwrap_or(115200);
        let (commands, events) = usb::monitor(port, baud);
        self.monitor = Some(Monitor {
            commands,
            events,
            pending: Vec::new(),
            stopping: false,
        });
        self.monitor_status.set_text("Opening serial port…");
        self.update_controls();
    }

    fn stop_monitor(&mut self) {
        if let Some(monitor) = &mut self.monitor
            && !monitor.stopping
        {
            monitor.stopping = true;
            let _ = monitor.commands.send(SerialCommand::Stop);
        }
    }

    fn update_monitor(&mut self) {
        let Some(monitor) = &mut self.monitor else {
            return;
        };
        for _ in 0..32 {
            let end = match monitor.events.try_recv() {
                Ok(SerialEvent::Connected) => {
                    self.monitor_status.set_text("Connected");
                    None
                }
                Ok(SerialEvent::Data(data)) => {
                    monitor.pending.extend(data);
                    let (text, keep) = decode_serial(&monitor.pending);
                    if !text.is_empty() {
                        let buffer = self.console.buffer().unwrap();
                        buffer.insert(&mut buffer.end_iter(), &text);
                        let excess = buffer.char_count() - CONSOLE_LIMIT;
                        if excess > 0 {
                            buffer.delete(
                                &mut buffer.start_iter(),
                                &mut buffer.iter_at_offset(excess),
                            );
                        }
                        self.console
                            .scroll_to_iter(&mut buffer.end_iter(), 0.0, false, 0.0, 1.0);
                    }
                    monitor.pending.drain(..keep);
                    None
                }
                Ok(SerialEvent::Closed(message)) => Some(message),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Some("Serial monitor stopped".into()),
            };
            if let Some(message) = end {
                self.monitor = None;
                self.monitor_status.set_text(&message);
                self.update_controls();
                return;
            }
        }
    }

    fn send_serial(&self) {
        let text = self.serial_input.text();
        if let Some(monitor) = &self.monitor
            && !text.is_empty()
            && monitor
                .commands
                .send(SerialCommand::Send(text.to_string()))
                .is_ok()
        {
            self.serial_input.set_text("");
        }
    }

    fn turn_auto_off(&mut self) {
        self.auto_enabled = false;
        self.setting_auto = true;
        self.auto.set_active(false);
        self.setting_auto = false;
    }

    fn update_controls(&self) {
        let ready = !self.operation_busy();
        let active = self.library.active();
        let has_packages = !self.library.packages.is_empty();
        self.firmware_card.set_sensitive(ready);
        self.firmware_arrow
            .set_text(if has_packages { "›" } else { "+" });
        self.firmware_card.set_tooltip_text(Some(if has_packages {
            "Open firmware library"
        } else {
            "Add firmware"
        }));
        if let Some(item) = active {
            self.firmware_title.set_text(&item.name);
            let version = if item.version.is_empty() {
                String::new()
            } else {
                format!(" · {}", item.version)
            };
            let plural = if item.images == 1 { "" } else { "s" };
            self.firmware_info.set_text(&format!(
                "{}{} · {} image{plural}\nSaved on this computer",
                item.family.label(),
                version,
                item.images
            ));
        } else {
            self.firmware_title.set_text(if has_packages {
                "Select firmware"
            } else {
                "Add firmware"
            });
            self.firmware_info.set_text(if has_packages {
                "Choose a package from the library"
            } else {
                "Choose a firmware ZIP or folder"
            });
        }
        let idle_serial = self.monitor.is_none();
        self.flash_ports
            .set_sensitive(ready && !self.ports.is_empty());
        self.flash_ports.set_visible(self.ports.len() > 1);
        self.flash_button.set_sensitive(
            ready && idle_serial && active.is_some() && self.flash_ports.active_id().is_some(),
        );
        self.auto.set_sensitive(ready && active.is_some());
        self.clear_history
            .set_sensitive(ready && !self.history.is_empty());
        self.manual_boot.set_sensitive(ready && !self.auto_enabled);
        self.connect
            .set_label(if idle_serial { "Connect" } else { "Disconnect" });
        self.connect
            .set_sensitive(!idle_serial || (ready && self.monitor_ports.active_id().is_some()));
        self.baud.set_sensitive(idle_serial);
        self.monitor_ports.set_sensitive(idle_serial);
        self.send.set_sensitive(!idle_serial);
        self.serial_input.set_sensitive(!idle_serial);
    }

    fn confirm_clear_history(this: &Rc<RefCell<Self>>) {
        let parent = {
            let mut ui = this.borrow_mut();
            if ui.operation_busy() || ui.history.is_empty() {
                return;
            }
            ui.dialog_open = true;
            ui.update_controls();
            ui.window.clone()
        };
        let prompt = gtk::MessageDialog::new(
            Some(&parent),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            "Clear device logs?",
        );
        prompt.set_secondary_text(Some(
            "Clearing the logs allows completed devices to be flashed again.",
        ));
        prompt.add_button("Cancel", gtk::ResponseType::Cancel);
        prompt.add_button("Clear logs", gtk::ResponseType::Accept);
        let weak = Rc::downgrade(this);
        prompt.connect_response(move |prompt, response| {
            // The response completes the dialog and no code reads the widget afterward.
            unsafe { prompt.destroy() };
            let Some(ui) = weak.upgrade() else { return };
            let mut ui = ui.borrow_mut();
            ui.dialog_open = false;
            if response == gtk::ResponseType::Accept {
                ui.turn_auto_off();
                match ui.store.clear_history() {
                    Ok(()) => {
                        ui.history.clear();
                        ui.consumed.clear();
                        ui.reset_suppression = None;
                        ui.progress.set_fraction(0.0);
                        ui.flash_button.set_label("Flash once");
                        ui.flash_status
                            .set_text("Logs cleared. Click Flash once or enable Auto-flash.");
                        ui.draw_history();
                    }
                    Err(error) => ui
                        .flash_status
                        .set_text(&format!("Could not clear logs. {error:#}")),
                }
            }
            ui.update_controls();
        });
        prompt.show_all();
    }

    fn draw_history(&self) {
        for child in self.history_rows.children().into_iter().skip(1) {
            self.history_rows.remove(&child);
        }
        if self.history.is_empty() {
            self.history_rows
                .pack_start(&label("No flash results yet", "muted"), false, false, 0);
        }
        for record in self.history.iter().take(50) {
            let status = if record.completed {
                "Completed"
            } else {
                "Failed"
            };
            let time = glib::DateTime::from_unix_local(record.time)
                .and_then(|date| date.format("%x %H:%M"))
                .map(|text| text.to_string())
                .unwrap_or_default();
            let row = column(3);
            row.style_context().add_class("history-row");
            row.pack_start(
                &label(
                    &format!(
                        "{status} · {}",
                        record.chip.as_deref().unwrap_or("Unknown chip")
                    ),
                    if record.completed { "section" } else { "error" },
                ),
                false,
                false,
                0,
            );
            row.pack_start(
                &label(
                    &format!(
                        "{} · {}\n{} · {time}",
                        record.mac.as_deref().unwrap_or("MAC unavailable"),
                        record.port,
                        record.package
                    ),
                    "muted",
                ),
                false,
                false,
                0,
            );
            if record.detail != "Verified" {
                row.pack_start(&label(&record.detail, ""), false, false, 0);
            }
            self.history_rows.pack_start(&row, false, false, 0);
        }
        self.history_rows.show_all();
    }

    fn open_library(this: &Rc<RefCell<Self>>) {
        let (parent, library) = {
            let mut ui = this.borrow_mut();
            if ui.operation_busy() {
                return;
            }
            ui.dialog_open = true;
            ui.update_controls();
            (ui.window.clone(), ui.library.clone())
        };
        if library.packages.is_empty() {
            Self::choose_firmware_source(this);
            return;
        }
        let dialog = gtk::Dialog::with_buttons(
            Some("Firmware library"),
            Some(&parent),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            &[
                ("Close", gtk::ResponseType::Close),
                ("Add firmware", gtk::ResponseType::Accept),
            ],
        );
        dialog.set_default_size(470, 400);
        let body = column(8);
        body.set_border_width(14);
        body.pack_start(
            &label("Click to select. Right-click to remove.", "muted"),
            false,
            false,
            0,
        );
        let list = column(5);
        let scroll = scroll(&list);
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        body.pack_start(&scroll, true, true, 0);
        dialog.content_area().pack_start(&body, true, true, 0);
        for item in library.packages {
            Self::add_library_row(this, &dialog, &list, item, library.selected);
        }
        let weak = Rc::downgrade(this);
        dialog.connect_response(move |dialog, response| {
            // The response completes this dialog and no code reads the widget afterward.
            unsafe { dialog.destroy() };
            if let Some(ui) = weak.upgrade() {
                if response == gtk::ResponseType::Accept {
                    Self::choose_firmware_source(&ui);
                } else {
                    let mut ui = ui.borrow_mut();
                    ui.dialog_open = false;
                    ui.update_controls();
                }
            }
        });
        dialog.show_all();
    }

    fn add_library_row(
        this: &Rc<RefCell<Self>>,
        dialog: &gtk::Dialog,
        list: &gtk::Box,
        item: Saved,
        selected: Option<uuid::Uuid>,
    ) {
        let row = gtk::Button::new();
        row.style_context().add_class("firmware-row");
        let active = Some(item.id) == selected;
        if active {
            row.style_context().add_class("selected");
        }
        let details = column(3);
        details.pack_start(&label(&item.title(), "package"), false, false, 0);
        let state = if active { " · Selected" } else { "" };
        details.pack_start(
            &label(
                &format!("{}{}\n{}", item.family.label(), state, item.folder),
                "muted",
            ),
            false,
            false,
            0,
        );
        row.add(&details);
        list.pack_start(&row, false, false, 0);
        let weak = Rc::downgrade(this);
        let parent = dialog.downgrade();
        let id = item.id;
        row.connect_clicked(move |_| {
            let (Some(ui), Some(dialog)) = (weak.upgrade(), parent.upgrade()) else {
                return;
            };
            {
                let mut ui = ui.borrow_mut();
                if ui.library.selected != Some(id) {
                    match ui.store.select(ui.library.clone(), id) {
                        Ok(library) => {
                            ui.library = library;
                            ui.turn_auto_off();
                            ui.progress.set_fraction(0.0);
                            ui.flash_status.set_text("Firmware selected");
                        }
                        Err(error) => ui
                            .flash_status
                            .set_text(&format!("Could not select firmware. {error:#}")),
                    }
                }
            }
            dialog.response(gtk::ResponseType::Close);
        });
        let weak = Rc::downgrade(this);
        let parent = dialog.downgrade();
        row.connect_button_press_event(move |row, event| {
            if event.button() != 3 {
                return glib::Propagation::Proceed;
            }
            if let (Some(ui), Some(dialog)) = (weak.upgrade(), parent.upgrade()) {
                Self::remove_prompt(&ui, &dialog, row, &item);
            }
            glib::Propagation::Stop
        });
    }

    fn remove_prompt(
        this: &Rc<RefCell<Self>>,
        parent: &gtk::Dialog,
        row: &gtk::Button,
        item: &Saved,
    ) {
        let prompt = gtk::MessageDialog::new(
            Some(parent),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            &format!("Remove {}?", item.title()),
        );
        prompt.set_secondary_text(Some("The saved copy will be removed from this computer."));
        prompt.add_button("Cancel", gtk::ResponseType::Cancel);
        prompt.add_button("Remove", gtk::ResponseType::Accept);
        let weak = Rc::downgrade(this);
        let row = row.downgrade();
        let parent = parent.downgrade();
        let id = item.id;
        prompt.connect_response(move |prompt, response| {
            // The prompt has finished and the remaining work only uses the library window.
            unsafe { prompt.destroy() };
            if response != gtk::ResponseType::Accept {
                return;
            }
            let Some(ui) = weak.upgrade() else { return };
            let mut ui = ui.borrow_mut();
            let empty = match ui.store.remove(ui.library.clone(), id) {
                Ok(library) => {
                    ui.library = library;
                    if ui.library.selected.is_none() {
                        ui.turn_auto_off();
                        ui.progress.set_fraction(0.0);
                    }
                    ui.flash_status.set_text("Firmware removed");
                    if let Some(row) = row.upgrade() {
                        row.hide();
                    }
                    ui.library.packages.is_empty()
                }
                Err(error) => {
                    ui.flash_status
                        .set_text(&format!("Could not remove firmware. {error:#}"));
                    true
                }
            };
            ui.update_controls();
            drop(ui);
            if empty && let Some(parent) = parent.upgrade() {
                parent.response(gtk::ResponseType::Close);
            }
        });
        prompt.show_all();
    }

    fn choose_firmware_source(this: &Rc<RefCell<Self>>) {
        let parent = this.borrow().window.clone();
        let dialog = gtk::Dialog::with_buttons(
            Some("Add firmware"),
            Some(&parent),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            &[
                ("Cancel", gtk::ResponseType::Cancel),
                ("Folder", gtk::ResponseType::Other(1)),
                ("ZIP file", gtk::ResponseType::Other(2)),
            ],
        );
        let response = dialog.run();
        // The response completes this dialog and no code reads the widget afterward.
        unsafe { dialog.destroy() };
        let action = match response {
            gtk::ResponseType::Other(1) => Some(gtk::FileChooserAction::SelectFolder),
            gtk::ResponseType::Other(2) => Some(gtk::FileChooserAction::Open),
            _ => None,
        };
        if let Some(action) = action {
            Self::pick_firmware(this, action);
        } else {
            let mut ui = this.borrow_mut();
            ui.dialog_open = false;
            ui.update_controls();
        }
    }

    fn pick_firmware(this: &Rc<RefCell<Self>>, action: gtk::FileChooserAction) {
        let parent = this.borrow().window.clone();
        let dialog = gtk::FileChooserNative::new(
            Some("Add firmware"),
            Some(&parent),
            action,
            Some("Add firmware"),
            Some("Cancel"),
        );
        if action == gtk::FileChooserAction::Open {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("ZIP files"));
            filter.add_mime_type("application/zip");
            filter.add_pattern("*.zip");
            filter.add_pattern("*.ZIP");
            dialog.add_filter(filter);
        }
        if let Some(folder) = dirs::download_dir()
            .filter(|path| path.is_dir())
            .or_else(dirs::home_dir)
        {
            dialog.set_current_folder(folder);
        }
        let response = dialog.run();
        let path = (response == gtk::ResponseType::Accept)
            .then(|| dialog.filename())
            .flatten();
        dialog.destroy();
        let mut ui = this.borrow_mut();
        ui.dialog_open = false;
        if let Some(path) = path {
            ui.import_firmware(path, None);
        }
        ui.update_controls();
    }

    fn import_firmware(&mut self, path: PathBuf, family: Option<Family>) {
        self.turn_auto_off();
        self.flash_status.set_text("Importing firmware…");
        let store = self.store.clone();
        let library = self.library.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        self.library_events = Some(receiver);
        std::thread::spawn(move || {
            let result = store.import(&path, library, family);
            let _ = sender.send(LibraryEvent::Imported(path, result));
        });
    }

    fn choose_chip(this: &Rc<RefCell<Self>>, path: PathBuf) {
        let parent = this.borrow().window.clone();
        let dialog = gtk::Dialog::with_buttons(
            Some("Choose the target chip"),
            Some(&parent),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            &[
                ("Cancel", gtk::ResponseType::Cancel),
                ("ESP32", gtk::ResponseType::Other(1)),
                ("ESP32-S3", gtk::ResponseType::Other(2)),
            ],
        );
        let weak = Rc::downgrade(this);
        dialog.connect_response(move |dialog, response| {
            // The chosen response is the last interaction with this dialog.
            unsafe { dialog.destroy() };
            if let Some(ui) = weak.upgrade() {
                let mut ui = ui.borrow_mut();
                ui.dialog_open = false;
                let family = match response {
                    gtk::ResponseType::Other(1) => Some(Family::Esp32),
                    gtk::ResponseType::Other(2) => Some(Family::Esp32s3),
                    _ => None,
                };
                if let Some(family) = family {
                    ui.import_firmware(path.clone(), Some(family));
                } else {
                    ui.flash_status.set_text("Import canceled");
                }
                ui.update_controls();
            }
        });
        dialog.show_all();
    }
}

fn connect_button(
    button: &gtk::Button,
    ui: &Rc<RefCell<Ui>>,
    action: impl Fn(&Rc<RefCell<Ui>>) + 'static,
) {
    let weak = Rc::downgrade(ui);
    button.connect_clicked(move |_| {
        if let Some(ui) = weak.upgrade() {
            action(&ui);
        }
    });
}

fn decode_serial(bytes: &[u8]) -> (String, usize) {
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_owned(), bytes.len()),
        Err(error) if error.error_len().is_none() => {
            let length = error.valid_up_to();
            (
                String::from_utf8_lossy(&bytes[..length]).into_owned(),
                length,
            )
        }
        Err(_) => {
            let incomplete = (1..=3)
                .find(|&tail| {
                    bytes.len() >= tail
                        && std::str::from_utf8(&bytes[bytes.len() - tail..]).is_err_and(|error| {
                            error.error_len().is_none() && error.valid_up_to() == 0
                        })
                })
                .unwrap_or(0);
            let length = bytes.len() - incomplete;
            (
                String::from_utf8_lossy(&bytes[..length]).into_owned(),
                length,
            )
        }
    }
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_line_wrap(true);
    label.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    if !class.is_empty() {
        label.style_context().add_class(class);
    }
    label
}

fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

fn card(title: &str) -> gtk::Box {
    let card = column(8);
    card.style_context().add_class("card");
    card.pack_start(&label(title, "section"), false, false, 0);
    card
}

fn scroll(widget: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.add(widget);
    scroll
}
