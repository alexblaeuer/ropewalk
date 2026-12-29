//! Colors from SPEC.md section 10.

use gtk::gdk;
use gtk::prelude::*;
use ropewalk_core::settings::{LabelColor, Scheme};
use ropewalk_core::storage::Theme;

/// How a terminal and its header look.
pub struct Terminal {
    pub background: &'static str,
    pub text: &'static str,
    /// The 16 basic colors, chosen for contrast on the background.
    pub palette: [&'static str; 16],
    /// Texts and icons in the header.
    muted: &'static str,
    /// Name of the active pane.
    bright: &'static str,
    /// Lines, and buttons under the pointer.
    raised: &'static str,
    entry: &'static str,
}

const ROPEWALK_DARK: Terminal = Terminal {
    background: "#0E1B1E",
    text: "#D7E2E1",
    palette: [
        "#24383D", "#F07F73", "#7FCB8F", "#DDB765", "#73A9E6", "#C799DE", "#74CBC3", "#C5D1D1",
        "#67797D", "#FFA598", "#A2E3AE", "#F2D48C", "#9DC6F7", "#DDB9EE", "#9BE5DE", "#F6F8F8",
    ],
    muted: "#A6B9BB",
    bright: "#F6F8F8",
    raised: "#24383D",
    entry: "#1C2C30",
};

const ROPEWALK_LIGHT: Terminal = Terminal {
    background: "#FBFCFC",
    text: "#16272A",
    palette: [
        "#000000", "#C8443A", "#297F43", "#976B0A", "#3672C8", "#985AB3", "#157F84", "#5E7176",
        "#4A5E62", "#B3322A", "#23763B", "#855D00", "#2362B5", "#85459F", "#0D6F74", "#37494D",
    ],
    muted: "#4A5E62",
    bright: "#0B1618",
    raised: "#DCE4E5",
    entry: "#EDF1F1",
};

const BLACK_AND_WHITE: Terminal = Terminal {
    background: "#000000",
    text: "#F2F2F2",
    palette: [
        "#2E2E2E", "#F0605A", "#4EC95A", "#D9C04A", "#6A9DF5", "#D57BDD", "#4CC8CE", "#D9D9D9",
        "#8A8A8A", "#FF8A84", "#7FE58A", "#F2DE7E", "#94BAFF", "#EBA3F0", "#84E3E8", "#FFFFFF",
    ],
    muted: "#C4C4C4",
    bright: "#FFFFFF",
    raised: "#333333",
    entry: "#1A1A1A",
};

/// Only the text and the grays are green. The other colors keep their meaning,
/// so that errors stay red.
const BLACK_AND_GREEN: Terminal = Terminal {
    background: "#000000",
    text: "#00FF41",
    palette: [
        "#0A3316", "#F0605A", "#4EC95A", "#D9C04A", "#6A9DF5", "#D57BDD", "#4CC8CE", "#A0DEB0",
        "#458A57", "#FF8A84", "#7DFF9A", "#F2DE7E", "#94BAFF", "#EBA3F0", "#84E3E8", "#DDFFE5",
    ],
    muted: "#00C935",
    bright: "#A8FFBC",
    raised: "#0B3B18",
    entry: "#06200D",
};

/// Only the text and the grays are yellow, as in the green scheme.
const BLACK_AND_YELLOW: Terminal = Terminal {
    background: "#000000",
    text: "#FFF04D",
    palette: [
        "#302D0C", "#F0605A", "#4EC95A", "#D9C04A", "#6A9DF5", "#D57BDD", "#4CC8CE", "#DEDAA6",
        "#8A8448", "#FF8A84", "#7FE58A", "#FFEC80", "#94BAFF", "#EBA3F0", "#84E3E8", "#FFFCE0",
    ],
    muted: "#D6C940",
    bright: "#FFF8B0",
    raised: "#3B3712",
    entry: "#201E0A",
};

pub fn terminal(scheme: Scheme) -> &'static Terminal {
    match scheme {
        Scheme::RopewalkDark => &ROPEWALK_DARK,
        Scheme::RopewalkLight => &ROPEWALK_LIGHT,
        Scheme::BlackAndWhite => &BLACK_AND_WHITE,
        Scheme::BlackAndGreen => &BLACK_AND_GREEN,
        Scheme::BlackAndYellow => &BLACK_AND_YELLOW,
    }
}

/// For a pane or a sample.
pub fn scheme_class(scheme: Scheme) -> &'static str {
    match scheme {
        Scheme::RopewalkDark => "ropewalk-dark",
        Scheme::RopewalkLight => "ropewalk-light",
        Scheme::BlackAndWhite => "black-and-white",
        Scheme::BlackAndGreen => "black-and-green",
        Scheme::BlackAndYellow => "black-and-yellow",
    }
}

/// Gives a widget the class of this scheme and takes that of others.
pub fn set_scheme(widget: &impl IsA<gtk::Widget>, scheme: Scheme) {
    for other in Scheme::ALL {
        if other != scheme {
            widget.remove_css_class(scheme_class(other));
        }
    }
    widget.add_css_class(scheme_class(scheme));
}

struct LabelColors {
    class: &'static str,
    /// Text in the header of a dark and a light terminal.
    on_dark: &'static str,
    on_light: &'static str,
    /// Marks in the tree and on tabs. Visible on light and dark.
    mark: &'static str,
}

impl LabelColors {
    /// Text in the header of a terminal with this scheme.
    fn on(&self, scheme: Scheme) -> &'static str {
        match scheme {
            Scheme::RopewalkLight => self.on_light,
            Scheme::RopewalkDark
            | Scheme::BlackAndWhite
            | Scheme::BlackAndGreen
            | Scheme::BlackAndYellow => self.on_dark,
        }
    }
}

fn label_colors(color: LabelColor) -> LabelColors {
    let (class, on_dark, on_light, mark) = match color {
        LabelColor::Red => ("label-red", "#FF9C8C", "#A3271B", "#D9534A"),
        LabelColor::Orange => ("label-orange", "#FF9E5E", "#93430A", "#D86F28"),
        LabelColor::Green => ("label-green", "#8FDBA0", "#1F6B34", "#3E9A55"),
        LabelColor::Teal => ("label-teal", "#74CBC3", "#0D5F63", "#2E938E"),
        LabelColor::Blue => ("label-blue", "#9DC6F7", "#1F5AA8", "#4A87CF"),
        LabelColor::Purple => ("label-purple", "#D3A9EA", "#7A3E9D", "#A268C2"),
        LabelColor::Gray => ("label-gray", "#B5C4C6", "#4A5E62", "#7C9094"),
    };
    LabelColors {
        class,
        on_dark,
        on_light,
        mark,
    }
}

/// Gives a widget the class of this label color and takes that of others.
pub fn set_label_color(widget: &impl IsA<gtk::Widget>, color: LabelColor) {
    for other in LabelColor::ALL {
        if other != color {
            widget.remove_css_class(label_colors(other).class);
        }
    }
    widget.add_css_class(label_colors(color).class);
}

/// Marks what receives commands. It has no other meaning.
pub const RECEIVES: &str = "#F0B429";

/// The dot on a tab with new output. Visible on light and dark.
pub const NEW_OUTPUT: &str = "#2A8A85";

pub fn label_mark(color: LabelColor) -> gdk::RGBA {
    self::color(label_colors(color).mark)
}

struct Colors {
    window: &'static str,
    panel: &'static str,
    /// Boxes with rows in the configuration windows.
    card: &'static str,
    text: &'static str,
    text_secondary: &'static str,
    line: &'static str,
    main_button: &'static str,
    main_button_text: &'static str,
    selection: &'static str,
    /// The selected tab.
    tab: &'static str,
    warning: &'static str,
    warning_text: &'static str,
    /// Around what is selected. Only with high contrast.
    edge: Option<&'static str>,
}

const LIGHT: Colors = Colors {
    window: "#E3E9EA",
    panel: "#F6F8F8",
    card: "#FFFFFF",
    text: "#16272A",
    text_secondary: "#4A5E62",
    line: "#C3CED0",
    main_button: "#0D5F63",
    main_button_text: "#FFFFFF",
    selection: "#CADDDE",
    tab: "#B5CFD1",
    warning: "#A3271B",
    warning_text: "#FFFFFF",
    edge: None,
};

const DARK: Colors = Colors {
    window: "#142124",
    panel: "#1C2C30",
    card: "#24363A",
    text: "#E3ECEC",
    text_secondary: "#A6B9BB",
    line: "#35494D",
    main_button: "#74CBC3",
    main_button_text: "#142124",
    selection: "#2B454A",
    tab: "#2B454A",
    warning: "#FF9C8C",
    warning_text: "#142124",
    edge: None,
};

const LIGHT_STRONG: Colors = Colors {
    window: "#E3E9EA",
    panel: "#FFFFFF",
    card: "#FFFFFF",
    text: "#000000",
    text_secondary: "#2B3A3D",
    line: "#4A5E62",
    main_button: "#084548",
    main_button_text: "#FFFFFF",
    selection: "#D3E3E4",
    tab: "#C4DADC",
    warning: "#7F1A10",
    warning_text: "#FFFFFF",
    edge: Some("#084548"),
};

const DARK_STRONG: Colors = Colors {
    window: "#0B1416",
    panel: "#142124",
    card: "#1C2C30",
    text: "#FFFFFF",
    text_secondary: "#D0DBDC",
    line: "#8CA0A3",
    main_button: "#8FE0D8",
    main_button_text: "#0B1416",
    selection: "#1F3438",
    tab: "#1F3438",
    warning: "#FFB9AE",
    warning_text: "#0B1416",
    edge: Some("#8FE0D8"),
};

/// Lines between and on terminals with high contrast. Visible on the background
/// of every color scheme.
const STRONG_LINE: &str = "#6F8589";

/// How strong the lines for the levels of the tree are, compared with the text.
pub fn guide_strength() -> f32 {
    if adw::StyleManager::default().is_high_contrast() {
        STRONG_GUIDE
    } else {
        0.22
    }
}

const STRONG_GUIDE: f32 = 0.6;

fn colors(manager: &adw::StyleManager) -> &'static Colors {
    match (manager.is_dark(), manager.is_high_contrast()) {
        (false, false) => &LIGHT,
        (true, false) => &DARK,
        (false, true) => &LIGHT_STRONG,
        (true, true) => &DARK_STRONG,
    }
}

/// For the constants in this file, which the test below checks.
pub fn color(text: &str) -> gdk::RGBA {
    text.parse().unwrap_or(gdk::RGBA::BLACK)
}

pub fn set_theme(theme: Theme) {
    adw::StyleManager::default().set_color_scheme(match theme {
        Theme::System => adw::ColorScheme::Default,
        Theme::Light => adw::ColorScheme::ForceLight,
        Theme::Dark => adw::ColorScheme::ForceDark,
    });
}

/// For everything that beeps. GTK asks this setting for its own widgets, and
/// each terminal follows it.
pub fn set_audio_bell(is_on: bool) {
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_error_bell(is_on);
    }
}

pub fn load() {
    // Silent until the settings are read, and if they cannot be read.
    set_audio_bell(false);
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
        provider.load_from_string(&css(colors(manager)));
    };
    apply(&manager);
    manager.connect_dark_notify(apply.clone());
    manager.connect_high_contrast_notify(apply);
}

/// What depends on the colors of the terminal.
fn terminal_css() -> String {
    let mut css = String::new();
    for scheme in Scheme::ALL {
        let Terminal {
            background,
            text,
            muted,
            bright,
            raised,
            entry,
            ..
        } = terminal(scheme);
        let class = scheme_class(scheme);
        css += &format!(
            "
.pane.{class} {{ background: {background}; color: {text}; }}
.{class} .pane-header .name, .{class} .pane-header .state {{ color: {muted}; }}
.{class} .pane-header.active .name {{ color: {bright}; }}
.{class} .pane-header button {{ color: {muted}; }}
.{class} .pane-header button:hover {{ color: {bright}; background: {raised}; }}
.{class} .find {{ border-top: 1px solid {raised}; border-bottom: 1px solid {raised}; }}
.{class} .find entry {{ background: {entry}; color: {text}; }}
.{class} .find button {{ color: {muted}; }}
.sample.{class}, .sample.{class} > text {{ background: {background}; color: {text}; }}
list.sample.{class} > row:selected {{ background: {raised}; color: {text}; }}
"
        );
        for color in LabelColor::ALL {
            let label = label_colors(color);
            let color = label.on(scheme);
            css += &format!(
                ".{class} .pane-label.{} {{ color: {color}; border-color: {color}; }}\n",
                label.class
            );
        }
    }
    for color in LabelColor::ALL {
        let label = label_colors(color);
        css += &format!(
            ".label-mark.{0} {{ background: {1}; }}\n.label-chip.{0} {{ border-color: {1}; }}\n",
            label.class, label.mark
        );
    }
    css
}

/// What high contrast needs beyond other colors. Yellow is hard to see on light
/// colors, so the dots get an outline and the focus has the color of the text.
fn strong_css(c: &Colors, edge: &str) -> String {
    format!(
        "
listview.tree > row:selected, list.credentials > row:selected, .config-sidebar row:selected {{ box-shadow: inset 0 0 0 1px {edge}; }}
tabbar tab:selected {{ box-shadow: inset 0 0 0 1px {edge}; }}
listview.tree > row:focus-visible, .config-sidebar row:focus-visible {{ outline-color: {text}; }}
.command-bar .lines:focus-within {{ outline-color: {text}; }}
.command-bar .grip:focus-visible .handle {{ background: {text}; }}
paned.side:focus > separator {{ background-image: image({text}); }}
.receives-dot, .label-mark {{ box-shadow: 0 0 0 1px currentColor; }}
.pane.ropewalk-light .pane-header.receives {{
    background-image: image(currentColor);
    background-size: 100% 3px;
    background-repeat: no-repeat;
}}
tabbar tab image {{ filter: drop-shadow(1px 0 0 {text}) drop-shadow(-1px 0 0 {text}); }}
tabbar tab .tab-close-button image {{ filter: none; }}
text > selection, label > selection {{ background-color: {main_button}; color: {main_button_text}; }}
.pane .pane-header .name, .pane .pane-header .state, .pane .pane-header .pane-label {{ color: inherit; }}
.pane .pane-header button, .pane .find button {{ color: inherit; }}
.pane .find {{ border-color: {STRONG_LINE}; }}
.pane .find entry {{ box-shadow: inset 0 0 0 1px {STRONG_LINE}; }}
.drop-mark {{ border: 3px solid {STRONG_LINE}; }}
paned > separator.wide, paned > separator.wide:hover {{ background: {STRONG_LINE}; }}
",
        text = c.text,
        main_button = c.main_button,
        main_button_text = c.main_button_text,
    )
}

fn css(c: &Colors) -> String {
    let strong = c.edge.map(|edge| strong_css(c, edge)).unwrap_or_default();
    terminal_css() + &format!(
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
@define-color card_bg_color {card};
@define-color card_fg_color {text};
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
.pane-header {{ min-height: 28px; padding: 0 6px 0 12px; font-size: 0.87em; }}
.pane-header button {{
    min-width: 24px;
    min-height: 22px;
    padding: 0;
}}
.pane-header button.save {{ padding: 0 5px; }}
.pane-label {{
    padding: 0 5px;
    border: 1px solid;
    border-radius: 4px;
    font-size: 0.9em;
}}
.label-mark {{ min-width: 3px; min-height: 14px; border-radius: 1px; }}
.pane-header.receives {{ box-shadow: inset 0 2px {receives}; }}
.receives-dot {{
    min-width: 7px;
    min-height: 7px;
    border-radius: 50%;
    background: {receives};
}}
.find {{ padding: 3px 6px 3px 12px; }}
.find entry {{ min-height: 26px; }}
.find button {{ min-width: 24px; min-height: 22px; padding: 0; }}
.command-bar {{ background: {window}; border-top: 1px solid {line}; padding: 0 10px 8px 10px; }}
.command-bar .grip {{ min-height: 11px; }}
.command-bar .handle {{ min-width: 32px; min-height: 3px; border-radius: 2px; background: {text_secondary}; }}
.command-bar .grip:hover .handle {{ background: {main_button}; }}
.command-bar .grip:focus-visible .handle {{ background: #F0B429; }}
.command-bar .controls {{ padding: 0 0 6px 2px; }}
.command-bar .controls button {{ padding: 3px 10px; min-height: 22px; }}
.command-bar button.send {{ background: {panel}; border: 1px solid {line}; }}
.command-bar .lines {{ background: {panel}; border: 1px solid {line}; border-radius: 6px; }}
.command-bar .lines textview, .command-bar .lines textview > text {{ background: none; }}
.command-bar .help {{ font-size: 0.93em; }}
.command-bar .lines:focus-within {{ outline: 2px solid #F0B429; outline-offset: -2px; }}
.drop-mark {{ background: alpha(#74CBC3, 0.3); border: 2px solid #74CBC3; }}
paned > separator.wide {{
    min-width: {divider}px;
    min-height: {divider}px;
    background: #081012;
    box-shadow: none;
}}
paned > separator.wide:hover {{ background: #35494D; }}
paned:focus > separator.wide {{ background: #F0B429; }}
paned.side > separator {{
    min-width: {side_line}px;
    background-color: transparent;
    background-image: image({line});
    background-size: {side_line}px 100%;
    background-position: left;
    background-repeat: no-repeat;
}}
paned.side > separator:hover {{ background-image: image({main_button}); }}
paned.side:focus > separator {{ background-image: image(#F0B429); }}
.side-panel {{ background: {window}; }}
.side-panel .search-row {{ padding: 8px; }}
.side-panel .search-row button {{ background: {panel}; border: 1px solid {line}; }}
.side-panel .search-row entry {{ background: {panel}; }}
listview.tree {{ background: none; padding-bottom: 24px; }}
listview.tree:drop(active) {{ box-shadow: none; }}
.drag-label {{ background: {panel}; color: {text}; border: 1px solid {line}; padding: 3px 10px; }}
listview.tree > row {{ padding: 0 8px 0 0; margin: 0 8px; border-radius: 6px; min-height: 0; }}
listview.tree > row:selected {{ background: {selection}; color: {text}; }}
listview.tree > row:hover:not(:selected) {{ background: alpha({selection}, 0.5); }}
listview.tree > row:focus-visible {{ outline: 2px solid #F0B429; outline-offset: -2px; }}
.tree-row.section {{ color: {main_button}; font-weight: bold; }}
.tree-row.folder label {{ font-weight: 600; }}
.tree-row .info, .tree-row.folder .info {{
    font-size: 0.87em;
    font-weight: normal;
    color: {text_secondary};
}}
.own-mark {{ color: {text_secondary}; }}
.tree-row.open .icon {{ color: {main_button}; }}
.tree-row.drop-before {{ box-shadow: inset 0 2px {main_button}; }}
.tree-row.drop-after {{ box-shadow: inset 0 -2px {main_button}; }}
.drop-into {{ box-shadow: inset 0 0 0 2px {main_button}; border-radius: 6px; }}
.details {{ background: {panel}; border-top: 1px solid {line}; padding: 10px; }}
.details label {{ font-size: 0.9em; }}
.details .title {{ font-weight: bold; font-size: 1em; }}
.details .error {{ color: {warning}; }}
.details button {{ padding: 4px 12px; }}
.details .own, .settings-hierarchy .own {{ font-weight: 600; }}
.details .own-settings {{ border-top: 1px solid {line}; margin-top: 4px; padding-top: 5px; }}
.details button.compact {{ min-height: 0; padding: 2px 9px; font-size: 0.9em; font-weight: normal; }}
.details button.inline {{ min-height: 0; padding: 0 4px; font-size: 0.9em; font-weight: normal; }}
.details button:not(.suggested-action):not(.inline) {{ background: {panel}; border: 1px solid {line}; }}
.problem-box {{ background: {panel}; color: {warning}; padding: 10px; border-bottom: 1px solid {line}; }}
tabbar .box {{ background: {window}; box-shadow: none; border-bottom: none; padding: 6px 4px 4px 4px; }}
tabbar tabbox {{ padding-bottom: 0; }}
tabbar tab {{ border-radius: 6px; margin-bottom: 0; }}
tabbar tab:selected {{ background: {tab}; color: {text}; }}
menubar {{ background: none; box-shadow: none; }}
.status-bar {{
    background: {window};
    border-top: 1px solid {line};
    padding: 3px 12px;
    font-size: 0.87em;
}}
.status-bar button {{
    min-height: 0;
    padding: 0 6px;
    margin: 0 -6px 0 0;
    font-weight: normal;
    font-size: 1em;
}}
.config-sidebar {{ background: {window}; border-right: 1px solid {line}; }}
.config-sidebar list {{ background: none; padding: 8px; }}
.config-sidebar row {{ min-height: 40px; margin: 1px 0; padding: 0 10px; border-radius: 8px; }}
.config-sidebar row:selected {{ background: {selection}; color: {text}; }}
.config-sidebar row:focus-visible {{ outline: 2px solid #F0B429; outline-offset: -2px; }}
.config-page {{ background: {panel}; }}
.config-page list.boxed-list {{ border: 1px solid {line}; box-shadow: none; }}
.config-page row .subtitle, .config-page .dim-label {{ color: {text_secondary}; opacity: 1; }}
.settings-hierarchy > row {{ border: none; padding: 0 14px; }}
.settings-hierarchy > row.setting {{ min-height: 42px; }}
.settings-hierarchy > row.setting:not(:first-child) {{ border-top: 1px solid {line}; }}
.settings-hierarchy > row.setting .name {{ font-weight: 500; }}
.settings-hierarchy > row.level {{ min-height: 28px; padding-left: 38px; background: {panel}; }}
.settings-hierarchy > row.level.overridden label:not(:first-child) {{ color: {text_secondary}; }}
.settings-hierarchy > row.level.applies {{ background: {selection}; font-weight: 600; }}
.settings-hierarchy .origin {{ min-height: 0; padding: 2px 6px; margin-right: -6px; font-weight: normal; color: {main_button}; }}
.settings-hierarchy .origin-name {{ text-decoration: underline; }}
.label-chip {{ padding: 0 5px; border: 1px solid; border-radius: 4px; font-size: 0.87em; }}
.nearer {{ background: none; }}
.nearer > row {{ padding: 5px 2px; }}
.nearer .own {{ font-weight: 600; }}
.nearer .secondary {{ font-size: 0.87em; }}
.in-row {{ margin: 12px; }}
row dropdown.value > button {{ background: none; box-shadow: none; font-weight: normal; }}
row dropdown.value > button:hover {{ background: alpha(currentColor, 0.07); }}
.config-page row textview, .config-page row textview > text {{ background: none; }}
.config-bottom scrollbar slider {{ min-height: 8px; }}
.config-heading {{ padding: 14px 10px 4px 10px; }}
row.wrong .subtitle {{ color: {warning}; opacity: 1; }}
.config-bottom {{ background: {window}; border-top: 1px solid {line}; padding: 8px 16px; min-height: 34px; }}
dialog.about headerbar {{ border-bottom: none; }}
button.tag, menubutton.small > button {{ min-height: 0; padding: 2px 10px; font-weight: normal; }}
button.tag {{ border-radius: 12px; background: {window}; border: 1px solid {line}; }}
button.tag:checked {{ background: {main_button}; color: {main_button_text}; }}
label.small {{ font-size: 0.87em; }}
list.rules > row {{ padding: 2px 10px; }}
list.credentials > row {{ padding: 6px 10px; }}
list.credentials > row:selected {{ background: {selection}; color: {text}; }}
list.credentials .title {{ font-weight: bold; }}
list.credentials .secondary {{ font-size: 0.87em; }}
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
        receives = RECEIVES,
        divider = crate::split::DIVIDER,
        side_line = crate::side_split::LINE,
        selection = c.selection,
        tab = c.tab,
        window = c.window,
        panel = c.panel,
        card = c.card,
        text = c.text,
        text_secondary = c.text_secondary,
        line = c.line,
        main_button = c.main_button,
        main_button_text = c.main_button_text,
        warning = c.warning,
        warning_text = c.warning_text,
    ) + &strong
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Contrast as WCAG defines it.
    fn contrast(a: &str, b: &str) -> f32 {
        let light = |text: &str| {
            let color: gdk::RGBA = text.parse().unwrap();
            let part = |c: f32| match c {
                c if c <= 0.04045 => c / 12.92,
                c => ((c + 0.055) / 1.055).powf(2.4),
            };
            0.2126 * part(color.red()) + 0.7152 * part(color.green()) + 0.0722 * part(color.blue())
        };
        let (a, b) = (light(a) + 0.05, light(b) + 0.05);
        a.max(b) / a.min(b)
    }

    #[test]
    fn terminal_colors_are_readable() {
        for scheme in Scheme::ALL {
            let look = terminal(scheme);
            // Black is made for backgrounds in the dark schemes.
            for (number, ink) in look.palette.iter().enumerate().skip(1) {
                let least = if number == 8 { 3.0 } else { 4.5 };
                let contrast = contrast(ink, look.background);
                assert!(contrast >= least, "{scheme:?} {number}: {contrast}");
            }
            // Black on a color, for example in the header of `htop`.
            for ink in &look.palette[1..7] {
                let contrast = contrast(look.palette[0], ink);
                assert!(contrast >= 4.0, "{scheme:?} black on {ink}: {contrast}");
            }
            for text in [look.text, look.muted, look.bright] {
                assert!(contrast(text, look.background) >= 4.5);
            }
        }
    }

    #[test]
    fn high_contrast_is_strong() {
        for c in [LIGHT_STRONG, DARK_STRONG] {
            let least = |ink: &str, behind: &str, least: f32| {
                let contrast = contrast(ink, behind);
                assert!(contrast >= least, "{ink} on {behind}: {contrast}");
            };
            let edge = c.edge.unwrap();
            for behind in [c.window, c.panel, c.card, c.selection, c.tab] {
                for text in [c.text, c.text_secondary, c.main_button, c.warning] {
                    least(text, behind, 7.0);
                }
                for line in [c.line, edge] {
                    least(line, behind, 3.0);
                }
                // The lines for the levels let some of the background through.
                let (ink, under) = (color(c.text), color(behind));
                let mix = |ink: f32, under: f32| {
                    let mixed = ink * STRONG_GUIDE + under * (1.0 - STRONG_GUIDE);
                    (mixed * 255.0).round() as u8
                };
                let guide = format!(
                    "#{:02X}{:02X}{:02X}",
                    mix(ink.red(), under.red()),
                    mix(ink.green(), under.green()),
                    mix(ink.blue(), under.blue())
                );
                least(&guide, behind, 3.0);
            }
            least(c.main_button_text, c.main_button, 7.0);
            least(c.warning_text, c.warning, 7.0);
        }
        for scheme in Scheme::ALL {
            let look = terminal(scheme);
            assert!(contrast(STRONG_LINE, look.background) >= 3.0, "{scheme:?}");
            // Also the texts in the header of a pane.
            assert!(contrast(look.text, look.background) >= 7.0, "{scheme:?}");
        }
    }

    #[test]
    fn the_selected_tab_is_readable() {
        for colors in [LIGHT, DARK] {
            let contrast = contrast(colors.text, colors.tab);
            assert!(contrast >= 4.5, "on {}: {contrast}", colors.tab);
        }
    }

    #[test]
    fn the_dot_for_new_output_is_visible() {
        for behind in [LIGHT.window, DARK.window] {
            let contrast = contrast(NEW_OUTPUT, behind);
            assert!(contrast >= 3.0, "on {behind}: {contrast}");
        }
    }

    #[test]
    fn labels_are_readable() {
        for color in LabelColor::ALL {
            let label = label_colors(color);
            for scheme in Scheme::ALL {
                let contrast = contrast(label.on(scheme), terminal(scheme).background);
                assert!(contrast >= 4.5, "{color:?} on {scheme:?}: {contrast}");
            }
            for behind in [
                LIGHT.window,
                LIGHT.selection,
                LIGHT.tab,
                DARK.window,
                DARK.selection,
                DARK.tab,
            ] {
                let contrast = contrast(label.mark, behind);
                assert!(contrast >= 2.0, "{color:?} on {behind}: {contrast}");
            }
        }
    }
}
