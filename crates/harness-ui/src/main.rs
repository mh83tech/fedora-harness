mod secrets;
mod widgets;
mod window;

use gtk4::prelude::*;
use harness_core::HarnessRuntime;
use libadwaita as adw;

use crate::window::HarnessWindow;

const APP_ID: &str = "io.github.fedora_harness.FedoraHarness";

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let (cmd_tx, ev_rx) = HarnessRuntime::spawn();

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .build();

    let ev_rx_cell = std::cell::RefCell::new(Some(ev_rx));
    app.connect_activate(move |app| {
        if let Some(win) = app.active_window() {
            win.present();
            return;
        }
        if let Some(rx) = ev_rx_cell.borrow_mut().take() {
            let win = HarnessWindow::build(app, cmd_tx.clone(), rx);
            win.present();
        }
    });

    app.run();
}
