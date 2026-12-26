use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::gio;
use gtk4::prelude::*;
use gtk4::{self as gtk, Orientation};
use vte4::prelude::*;
use vte4::{PtyFlags, Terminal};

#[derive(Clone)]
pub struct TerminalDrawer {
    pub revealer: gtk::Revealer,
    terminal: Terminal,
    cwd_label: gtk::Label,
    active_cwd: Rc<RefCell<PathBuf>>,
    spawned: Rc<RefCell<bool>>,
}

impl TerminalDrawer {
    pub fn new() -> Self {
        let initial_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let active_cwd = Rc::new(RefCell::new(initial_cwd.clone()));
        let spawned = Rc::new(RefCell::new(false));

        let container = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .height_request(220)
            .build();

        container.append(&gtk::Separator::new(Orientation::Horizontal));

        let toolbar = gtk::Box::builder()
            .orientation(Orientation::Horizontal)
            .spacing(8)
            .margin_start(12)
            .margin_end(8)
            .margin_top(4)
            .margin_bottom(4)
            .build();

        toolbar.append(&gtk::Image::from_icon_name("utilities-terminal-symbolic"));
        toolbar.append(
            &gtk::Label::builder()
                .label("Terminal")
                .css_classes(["heading"])
                .build(),
        );

        let cwd_label = gtk::Label::builder()
            .label(initial_cwd.to_string_lossy().as_ref())
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Start)
            .css_classes(["dim-label", "caption", "monospace"])
            .build();
        toolbar.append(&cwd_label);

        let respawn_btn = gtk::Button::builder()
            .label("Restart in Worktree")
            .css_classes(["flat"])
            .build();
        toolbar.append(&respawn_btn);

        container.append(&toolbar);

        let terminal = Terminal::builder()
            .hexpand(true)
            .vexpand(true)
            .scrollback_lines(5000)
            .build();

        let scroller = gtk::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&terminal)
            .build();
        container.append(&scroller);

        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .reveal_child(false)
            .child(&container)
            .build();

        let drawer = Self {
            revealer,
            terminal,
            cwd_label,
            active_cwd,
            spawned,
        };

        {
            let d = drawer.clone();
            respawn_btn.connect_clicked(move |_| {
                let cwd = d.active_cwd.borrow().clone();
                d.spawn_shell(&cwd);
            });
        }

        drawer
    }

    pub fn set_revealed(&self, show: bool) {
        self.revealer.set_reveal_child(show);
        if show && !*self.spawned.borrow() {
            let cwd = self.active_cwd.borrow().clone();
            self.spawn_shell(&cwd);
        }
    }

    pub fn set_working_directory(&self, path: &Path) {
        *self.active_cwd.borrow_mut() = path.to_path_buf();
        self.cwd_label.set_label(&path.to_string_lossy());
    }

    fn spawn_shell(&self, cwd: &Path) {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
        let working_dir = cwd.to_string_lossy().to_string();
        let argv = [shell.as_str()];
        let envv: [&str; 0] = [];
        let cancellable: Option<&gio::Cancellable> = None;

        self.terminal.reset(true, true);
        self.terminal.spawn_async(
            PtyFlags::DEFAULT,
            Some(&working_dir),
            &argv,
            &envv,
            gtk::glib::SpawnFlags::DEFAULT,
            || {},
            -1,
            cancellable,
            |res| {
                if let Err(e) = res {
                    tracing::warn!("failed to spawn VTE shell: {e}");
                }
            },
        );
        *self.spawned.borrow_mut() = true;
    }
}
