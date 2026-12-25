//! Colours from SPEC.md section 10.

use gtk::gdk;

pub const TERMINAL_BACKGROUND: &str = "#0E1B1E";
pub const TERMINAL_TEXT: &str = "#D7E2E1";
/// The 16 basic colours, chosen for contrast on the terminal background.
pub const TERMINAL_PALETTE: [&str; 16] = [
    "#24383D", "#F07F73", "#7FCB8F", "#DDB765", "#73A9E6", "#C799DE", "#74CBC3", "#C5D1D1",
    "#67797D", "#FFA598", "#A2E3AE", "#F2D48C", "#9DC6F7", "#DDB9EE", "#9BE5DE", "#F6F8F8",
];

struct Colors {
    window: &'static str,
    panel: &'static str,
    text: &'static str,
    text_secondary: &'static str,
    line: &'static str,
    main_button: &'static str,
    main_button_text: &'static str,
    warning: &'static str,
    warning_text: &'static str,
}

const LIGHT: Colors = Colors {
    window: "#E3E9EA",
    panel: "#F6F8F8",
    text: "#16272A",
    text_secondary: "#4A5E62",
    line: "#C3CED0",
    main_button: "#0D5F63",
    main_button_text: "#FFFFFF",
    warning: "#A3271B",
    warning_text: "#FFFFFF",
};

const DARK: Colors = Colors {
    window: "#142124",
    panel: "#1C2C30",
    text: "#E3ECEC",
    text_secondary: "#A6B9BB",
    line: "#35494D",
    main_button: "#74CBC3",
    main_button_text: "#142124",
    warning: "#FF9C8C",
    warning_text: "#142124",
};

/// For the constants in this file, which the test below checks.
pub fn color(text: &str) -> gdk::RGBA {
    text.parse().unwrap_or(gdk::RGBA::BLACK)
}

pub fn load() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let manager = adw::StyleManager::default();
    let apply = move |manager: &adw::StyleManager| {
        provider.load_from_string(&css(if manager.is_dark() { &DARK } else { &LIGHT }));
    };
    apply(&manager);
    manager.connect_dark_notify(apply);
}

fn css(c: &Colors) -> String {
    format!(
        "
@define-color window_bg_color {window};
@define-color window_fg_color {text};
@define-color view_bg_color {panel};
@define-color view_fg_color {text};
@define-color headerbar_bg_color {window};
@define-color headerbar_fg_color {text};
@define-color headerbar_backdrop_color {window};
@define-color dialog_bg_color {panel};
@define-color dialog_fg_color {text};
@define-color accent_bg_color {main_button};
@define-color accent_fg_color {main_button_text};
@define-color accent_color {main_button};
@define-color destructive_bg_color {warning};
@define-color destructive_fg_color {warning_text};
@define-color destructive_color {warning};
@define-color error_color {warning};

headerbar {{ border-bottom: 1px solid {line}; }}
.app-name {{ font-weight: bold; }}
.secondary {{ color: {text_secondary}; }}
.pane {{ background: {terminal}; color: {terminal_text}; }}
.pane-header {{ min-height: 28px; padding: 0 6px 0 12px; font-size: 0.87em; }}
.pane-header .name {{ color: #A6B9BB; }}
.pane-header.active .name {{ color: #F6F8F8; }}
.pane-header .state {{ color: #A6B9BB; }}
.pane-header button {{
    min-width: 24px;
    min-height: 22px;
    padding: 0;
    color: #A6B9BB;
}}
.pane-header button:hover {{ color: #F6F8F8; background: #24383D; }}
.drop-mark {{ background: alpha(#74CBC3, 0.3); border: 2px solid #74CBC3; }}
paned > separator.wide {{
    min-width: {divider}px;
    min-height: {divider}px;
    background: #081012;
    box-shadow: none;
}}
paned > separator.wide:hover {{ background: #35494D; }}
paned:focus > separator.wide {{ background: #F0B429; }}
tabbar .box {{ background: {window}; box-shadow: none; border-bottom: none; padding: 6px 4px 0 4px; }}
tabbar tabbox {{ padding-bottom: 0; }}
tabbar tab {{ border-radius: 6px 6px 0 0; margin-bottom: 0; }}
tabbar tab:selected {{ background: {terminal}; color: #F6F8F8; }}
menubar {{ background: none; box-shadow: none; }}
.status-bar {{
    background: {window};
    border-top: 1px solid {line};
    padding: 3px 12px;
    font-size: 0.87em;
}}
.terminal {{ padding: 0; }}
.terminal > vte-terminal {{ padding: 6px 12px; }}
.pane-message {{
    background: {panel};
    color: {text};
    border-top: 1px solid {line};
    padding: 8px 12px;
}}
.pane-message.problem {{ color: {warning}; }}
",
        divider = crate::split::DIVIDER,
        window = c.window,
        panel = c.panel,
        text = c.text,
        text_secondary = c.text_secondary,
        line = c.line,
        main_button = c.main_button,
        main_button_text = c.main_button_text,
        warning = c.warning,
        warning_text = c.warning_text,
        terminal = TERMINAL_BACKGROUND,
        terminal_text = TERMINAL_TEXT,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_valid() {
        for text in TERMINAL_PALETTE
            .iter()
            .chain(&[TERMINAL_BACKGROUND, TERMINAL_TEXT])
        {
            assert!(text.parse::<gdk::RGBA>().is_ok(), "{text}");
        }
    }
}
