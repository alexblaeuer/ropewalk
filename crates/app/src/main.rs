//! Ropewalk: SSH sessions in a GTK window.

mod about;
mod args;
mod bar_split;
mod bulk_dialog;
mod command_bar;
mod config_window;
mod copy_dialog;
mod credentials;
mod dialogs;
mod edit_dialog;
mod find;
mod header_layout;
mod help;
mod highlights;
mod icons;
mod inventories;
mod library;
mod manager_window;
mod method_picker;
mod nearer;
mod pane;
mod pickers;
mod quick_connect;
mod remote_dialog;
mod safe;
mod server_dialog;
mod settings_dialog;
mod settings_fields;
mod settings_hierarchy;
mod shortcuts;
mod side_split;
mod split;
mod status_bar;
mod style;
mod tab_numbers;
mod tag_picker;
mod templates;
mod term_view;
mod transfers;
mod tree_panel;
mod tree_view;
#[cfg(feature = "update-check")]
mod updates;
mod window;
mod words;
mod workspace;
mod wrap;

use std::process::ExitCode;

use adw::prelude::*;
use gtk::{gio, glib};
use library::Library;
use ropewalk_core::inventory::Sources;
use ropewalk_core::session::Sessions;
use ropewalk_core::storage::{self, Storage};
use ropewalk_core::transfer::Transfer;
use ropewalk_core::vault::Vault;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::prelude::*;

const APP_ID: &str = "io.github.alexblaeuer.Ropewalk";

fn main() -> ExitCode {
    let start = match args::parse(std::env::args_os().skip(1)) {
        Ok(args::Command::Start(start)) => start,
        Ok(args::Command::Help) => {
            println!("{}", args::HELP);
            return ExitCode::SUCCESS;
        }
        Ok(args::Command::Version) => {
            println!("Ropewalk {}", about::VERSION);
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("ropewalk: {message}\n\n{}", args::HELP);
            return ExitCode::from(2);
        }
    };

    // Only our own messages, plus problems from libraries. Their debug output
    // could contain more about a session than belongs in a log.
    let filter = Targets::new()
        .with_default(LevelFilter::WARN)
        .with_target("ropewalk", LevelFilter::INFO)
        .with_target("ropewalk_core", LevelFilter::INFO);
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(filter),
        )
        .init();

    // SSH and file work runs here, never on the main thread.
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("ropewalk-ssh")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("ropewalk: could not start: {error}");
            return ExitCode::FAILURE;
        }
    };

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(|_| {
        style::load();
        gtk::Window::set_default_icon_name(APP_ID);
    });
    let sessions = Sessions::new(runtime.handle().clone());
    let storage = Storage::new(
        runtime.handle().clone(),
        storage::config_folder(),
        storage::cache_folder(),
    );
    let vault = Vault::new(runtime.handle().clone(), storage::data_folder());
    let sources = Sources::new(runtime.handle().clone());
    #[cfg(feature = "update-check")]
    let releases = updates::releases(runtime.handle().clone());
    app.connect_activate(move |app| {
        let library = Library::new(
            storage.clone(),
            Transfer::new(storage.clone(), vault.clone()),
            sessions.clone(),
            sources.clone(),
            #[cfg(feature = "update-check")]
            releases.clone(),
        );
        window::open(app, &sessions, &library, &vault, start.clone());
    });
    // The arguments were handled above.
    let code = app.run_with_args::<&str>(&[]);
    runtime.shutdown_background();
    if code == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
