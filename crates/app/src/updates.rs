//! Tells the user about a newer release. Only looks if the user agreed, and
//! never downloads or installs anything.
//!
//! Packages that get their updates in another way can leave this out:
//! `cargo build --release --no-default-features`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use ropewalk_core::releases::{ReleaseError, Releases, is_due};
use tokio::runtime::Handle;

use crate::about::{VERSION, WEBSITE};
use crate::dialogs::{CANCEL, CONTINUE};
use crate::library::now;
use crate::safe::Safe;

const FIRST_CHECK: Duration = Duration::from_secs(5);
/// How often to see whether a day has passed. The window can stay open for
/// weeks.
const INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The notification service of the desktop. Ropewalk talks to it itself: the
/// notifications of `gio::Application` find their way back only to a program
/// that runs once.
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

thread_local! {
    /// Waits for a click on the notification.
    static CLICKS: RefCell<Option<gio::SignalSubscription>> = const { RefCell::new(None) };
}

pub fn releases(runtime: Handle) -> Releases {
    // For tests with a server of their own.
    if cfg!(debug_assertions)
        && let Ok(address) = std::env::var("ROPEWALK_UPDATE_URL")
    {
        return Releases::at(runtime, address);
    }
    Releases::new(runtime)
}

fn download_page() -> String {
    format!("{WEBSITE}/releases/latest")
}

async fn find_newer(safe: &Safe) -> Result<Option<String>, ReleaseError> {
    safe.library.releases.newer_than(VERSION).await
}

/// Asks once whether to look for new versions, and starts to look regularly.
pub fn start(safe: &Rc<Safe>) {
    offer(safe);
    for (delay, repeat) in [(FIRST_CHECK, false), (INTERVAL, true)] {
        let weak = Rc::downgrade(safe);
        glib::timeout_add_local(delay, move || {
            let Some(safe) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            glib::spawn_future_local(async move { check_if_due(&safe).await });
            if repeat {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    }
}

fn offer(safe: &Rc<Safe>) {
    let safe = safe.clone();
    glib::spawn_future_local(async move {
        // A problem with the file is reported by those who read it first.
        let Ok(updates) = safe.library.storage.load_updates().await else {
            return;
        };
        if updates.look.is_some() {
            return;
        }
        let dialog = adw::AlertDialog::new(
            Some("Look for new versions?"),
            Some(
                "Ropewalk can ask GitHub once a day whether there is a newer version, and notify \
                 you. It does not install anything. You can change this in the settings.",
            ),
        );
        dialog.add_responses(&[(CANCEL, "Don't look"), (CONTINUE, "Look for updates")]);
        dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some(CONTINUE));
        dialog.set_close_response(CANCEL);
        let look = safe.ask(dialog, false).await == CONTINUE;
        if let Err(error) = save_choice(&safe, look).await {
            safe.say(&error);
        }
        check_if_due(&safe).await;
    });
}

/// `None` if the user was not asked yet, or the file cannot be read.
pub async fn choice(safe: &Safe) -> Option<bool> {
    safe.library.storage.load_updates().await.ok()?.look
}

pub async fn save_choice(safe: &Safe, look: bool) -> Result<(), String> {
    let change = move |updates: &mut ropewalk_core::storage::Updates| updates.look = Some(look);
    let saved = safe.library.storage.edit_updates(change).await;
    saved.map_err(|error| error.to_string())
}

async fn check_if_due(safe: &Rc<Safe>) {
    let storage = &safe.library.storage;
    // Read each time, because another Ropewalk may have looked.
    let Ok(updates) = storage.load_updates().await else {
        return;
    };
    if updates.look != Some(true) || !is_due(updates.last_check, now()) {
        return;
    }
    // An error is for example a missing connection. The next hour tries again.
    let Ok(newer) = find_newer(safe).await else {
        return;
    };
    let Ok(updates) = storage.load_updates().await else {
        return;
    };
    let announce = newer.filter(|version| {
        updates.look == Some(true) && updates.announced.as_ref() != Some(version)
    });
    let announced = announce.clone();
    let saved = storage
        .edit_updates(move |updates| {
            updates.last_check = now();
            if announced.is_some() {
                updates.announced = announced;
            }
        })
        .await;
    if let Err(error) = saved {
        // Otherwise it would be announced again and again.
        tracing::warn!("the check for updates could not be remembered: {error}");
        return;
    }
    if let Some(version) = announce {
        let text = format!("Ropewalk {version} is available");
        if let Err(error) = notify(safe, &text).await {
            tracing::warn!("no notification could be shown: {}", error.message());
        }
        // Also seen without notifications, or when they are switched off.
        safe.say(&format!("{text}. See Edit > Settings."));
    }
}

async fn notify(safe: &Rc<Safe>, title: &str) -> Result<(), glib::Error> {
    let connection = gio::bus_get_future(gio::BusType::Session).await?;
    let hints = HashMap::from([("desktop-entry", crate::APP_ID.to_variant())]);
    let notification = (
        "Ropewalk",
        0_u32,
        crate::APP_ID,
        title,
        format!("You have version {VERSION}."),
        vec!["default", "Open", "open", "Open download page"],
        hints,
        -1_i32,
    );
    let answer = connection
        .call_future(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_PATH,
            NOTIFICATIONS,
            "Notify",
            Some(&notification.to_variant()),
            Some(
                glib::VariantTy::new("(u)")
                    .map_err(|_| glib::Error::new(gio::IOErrorEnum::Failed, "unknown type"))?,
            ),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await?;
    let shown = answer.get::<(u32,)>();
    let weak = Rc::downgrade(safe);
    let clicks = connection.subscribe_to_signal(
        Some(NOTIFICATIONS),
        Some(NOTIFICATIONS),
        Some("ActionInvoked"),
        Some(NOTIFICATIONS_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            // Clicks on the notifications of all programs arrive here.
            let clicked = signal
                .parameters
                .get::<(u32, String)>()
                .map(|(id, _)| (id,));
            if clicked.is_some()
                && clicked == shown
                && let Some(safe) = weak.upgrade()
            {
                open_download_page(&safe);
            }
        },
    );
    CLICKS.set(Some(clicks));
    Ok(())
}

fn open_download_page(safe: &Rc<Safe>) {
    let safe = safe.clone();
    let window = safe.dialogs.window();
    gtk::UriLauncher::new(&download_page()).launch(
        window.as_ref(),
        gio::Cancellable::NONE,
        move |result| {
            if result.is_err() {
                safe.say(&format!("Your browser could not open {}", download_page()));
            }
        },
    );
}

/// Looks right away, also if the daily check is off, and shows the result.
pub fn show(safe: &Rc<Safe>) {
    let dialog = adw::AlertDialog::new(Some("Check for updates"), Some("Checking…"));
    dialog.add_responses(&[(CANCEL, "Close")]);
    dialog.set_close_response(CANCEL);
    let (safe, shown) = (safe.clone(), dialog.downgrade());
    let asking = safe.clone();
    glib::spawn_future_local(async move {
        let newer = find_newer(&asking).await;
        // It may have been closed meanwhile.
        let Some(dialog) = shown.upgrade() else {
            return;
        };
        match newer {
            Ok(Some(version)) => {
                dialog.set_heading(Some(&format!("Ropewalk {version} is available")));
                dialog.set_body(&format!("You have version {VERSION}."));
                dialog.add_responses(&[(CONTINUE, "Open download page")]);
                dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
                dialog.set_default_response(Some(CONTINUE));
            }
            Ok(None) => dialog.set_body(&format!(
                "No newer version found. You have version {VERSION}."
            )),
            Err(error) => dialog.set_body(&error.to_string()),
        }
    });
    glib::spawn_future_local(async move {
        if safe.ask(dialog, false).await == CONTINUE {
            open_download_page(&safe);
        }
    });
}

/// For the settings: a button that looks right away, and the result next to it,
/// where it is seen without scrolling. A link to a newer version takes the place
/// of the button.
pub fn check_now(safe: &Rc<Safe>) -> gtk::Box {
    let button = gtk::Button::builder()
        .label("Check now")
        .valign(gtk::Align::Center)
        .build();
    let result = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .build();
    let link = gtk::LinkButton::builder()
        .uri(download_page())
        .label("Open download page")
        .valign(gtk::Align::Center)
        .visible(false)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.append(&button);
    content.append(&link);
    content.append(&result);
    let safe = Rc::downgrade(safe);
    button.connect_clicked(move |button| {
        let Some(safe) = safe.upgrade() else { return };
        button.set_sensitive(false);
        result.set_label("Checking…");
        let (button, result, link) = (button.clone(), result.clone(), link.clone());
        glib::spawn_future_local(async move {
            let newer = find_newer(&safe).await;
            let is_newer = matches!(newer, Ok(Some(_)));
            link.set_visible(is_newer);
            button.set_visible(!is_newer);
            result.set_label(&match newer {
                Ok(Some(version)) => format!("{version} is available."),
                Ok(None) => "No newer version found.".to_owned(),
                Err(error) => error.to_string(),
            });
            button.set_sensitive(true);
        });
    });
    content
}
