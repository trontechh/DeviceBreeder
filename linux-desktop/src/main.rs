mod firmware;
mod ui;
mod usb;

fn main() -> gtk::glib::ExitCode {
    ui::run()
}
