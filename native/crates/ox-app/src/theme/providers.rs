// SPDX-License-Identifier: AGPL-3.0-only
//! The skin's CSS providers and their place in GTK's style cascade.
//!
//! Ports the stylesheet half of `apply_native_theme` in
//! `v2.0.0:desktop/winspace.py`. GTK's built-in theme is forced underneath the
//! skin so the desktop theme (Zorin's) cannot leak into it; only this
//! application's GTK settings change, never GNOME's.

use std::cell::Cell;

use gtk::prelude::*;
use gtk::{gdk, glib};

use ox_core::settings::IconSpacing;

use super::accent::{self, Accent};
use super::contrast::Contrast;
use super::desktop_text::font_family_rule;
use super::fonts::{css_for_text_size, css_for_text_size_with_spacing};
use super::stylesheets;
use super::Appearance;
use crate::icons;
use crate::text_size::TextSize;

/// A provider's place in the skin's cascade. Each layer sits one step
/// above the one before it, above the application priority, so it wins
/// over the layers before it.
#[derive(Debug, Clone, Copy)]
enum Layer {
    /// The rules of every region of the window, and the colours of the
    /// places' glyphs ([`icons::tint_stylesheet`]).
    Rules,
    /// Font sizes and heights generated for the text size.
    TextSize,
    /// The colour tokens the rules use.
    Palette,
    /// The desktop's accent over the palette's.
    Accent,
    /// The high-contrast rules.
    HighContrast,
}

impl Layer {
    /// The GTK style priority of this layer.
    fn priority(self) -> u32 {
        let steps_above_application = match self {
            Layer::Rules => 0,
            Layer::TextSize => 1,
            Layer::Palette => 2,
            Layer::Accent => 3,
            Layer::HighContrast => 4,
        };
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + steps_above_application
    }
}

/// The providers the skin reloads after installing them, one per
/// [`Layer`] whose stylesheet changes. The rules never change, so their
/// provider is not kept.
#[derive(Debug)]
pub(super) struct Providers {
    /// The GTK settings of the display the skin is installed on, whose
    /// dark variant follows the palette; `None` when detached.
    settings: Option<gtk::Settings>,
    /// The colour tokens of the drawn [`Appearance`].
    palette: gtk::CssProvider,
    /// Font sizes and heights for the text size.
    text_size: gtk::CssProvider,
    /// The accent's tokens, empty for the Windows blue.
    accent: gtk::CssProvider,
    /// The high-contrast rules, empty at normal contrast.
    high_contrast: gtk::CssProvider,
    /// How often the colours were drawn anew.
    color_changes: Cell<u32>,
}

impl Providers {
    /// Forces GTK's built-in theme on `display` and adds the skin over it:
    /// the palette of `appearance` at the default text size and normal
    /// contrast.
    pub(super) fn install(display: &gdk::Display, appearance: Appearance) -> Self {
        let settings = gtk::Settings::for_display(display);
        settings.set_gtk_theme_name(Some(BUILTIN_THEME));
        let providers = Self::starting(Some(settings.clone()), appearance);
        draw_builtin_variant(&settings, appearance);
        keep_builtin_variant(&settings);
        add_to_display(display, &provider_with(stylesheets::RULES), Layer::Rules);
        add_to_display(display, &provider_with(&icons::tint_stylesheet()), Layer::Rules);
        add_to_display(display, &providers.text_size, Layer::TextSize);
        add_to_display(display, &providers.palette, Layer::Palette);
        add_to_display(display, &providers.accent, Layer::Accent);
        add_to_display(display, &providers.high_contrast, Layer::HighContrast);
        providers
    }

    /// Providers on no display, for a skin that draws nothing: neither
    /// their stylesheets nor any display's GTK settings change what a
    /// window shows.
    #[cfg(test)]
    pub(super) fn detached() -> Self {
        Self::starting(None, Appearance::Light)
    }

    /// The providers loaded with what a skin starts with: the palette of
    /// `appearance`, the default text size and no high-contrast rules.
    /// Drawing a palette switches the dark variant of `settings`, when
    /// given.
    fn starting(settings: Option<gtk::Settings>, appearance: Appearance) -> Self {
        Self {
            settings,
            palette: provider_with(stylesheets::palette(appearance)),
            text_size: provider_with(&css_for_text_size(TextSize::DEFAULT)),
            accent: provider_with(""),
            high_contrast: provider_with(""),
            color_changes: Cell::new(0),
        }
    }

    /// How often the palette, the accent or the contrast was drawn anew.
    pub(super) fn color_changes(&self) -> u32 {
        self.color_changes.get()
    }

    fn count_color_change(&self) {
        self.color_changes.set(self.color_changes.get().wrapping_add(1));
    }

    /// Loads the palette of `appearance`.
    pub(super) fn draw_palette(&self, appearance: Appearance) {
        self.palette.load_from_string(stylesheets::palette(appearance));
        self.count_color_change();
        // GTK's built-in theme draws whatever the skin leaves unstyled, so
        // it switches variant too. These are the settings of the skin's own
        // display in this application; GNOME's are never changed.
        if let Some(settings) = &self.settings {
            draw_builtin_variant(settings, appearance);
        }
    }

    /// Loads the tokens of `accent` in `appearance`; with `neutral_items`
    /// the file list's items keep Windows' colors.
    pub(super) fn draw_accent(&self, accent: Accent, appearance: Appearance, neutral_items: bool) {
        self.accent
            .load_from_string(&accent::stylesheet(accent, appearance, neutral_items));
        self.count_color_change();
    }

    /// Loads the font sizes and heights of `size`, `icon_spacing`, and the
    /// font `family` over the Windows stack when one is given.
    pub(super) fn draw_text_size(&self, size: TextSize, family: Option<&str>, icon_spacing: IconSpacing) {
        let mut css = css_for_text_size_with_spacing(size, icon_spacing);
        if let Some(family) = family {
            css.push_str(&font_family_rule(family));
        }
        self.text_size.load_from_string(&css);
    }

    /// Places text on whole pixels with the desktop's hinting (`sharp`),
    /// or gives font rendering back to GTK and the desktop.
    pub(super) fn draw_sharp_text(&self, sharp: bool) {
        if let Some(settings) = &self.settings {
            set_sharp_text(settings, sharp);
        }
    }

    /// Loads the high-contrast rules for [`Contrast::High`] and empties
    /// their provider for [`Contrast::Normal`].
    pub(super) fn draw_contrast(&self, contrast: Contrast) {
        let rules = match contrast {
            Contrast::Normal => "",
            Contrast::High => stylesheets::HIGH_CONTRAST_RULES,
        };
        self.high_contrast.load_from_string(rules);
        self.count_color_change();
    }
}

/// GTK's own theme, which the skin draws over.
const BUILTIN_THEME: &str = "Default";

/// GTK's setting of the desktop's colour scheme, since GTK 4.20.
const BUILTIN_SCHEME: &str = "gtk-interface-color-scheme";

/// Draws GTK's own theme in the variant of `appearance`. GTK parses its
/// whole theme again each time it is told, even when nothing changes, so
/// it is not told what it draws already.
///
/// What it draws is what it was told last, not the desktop's scheme: GTK
/// starts in that scheme, but forgets it as soon as the application names
/// a theme, as [`Providers::install`] does, and is then light on a dark
/// desktop too. [`keep_builtin_variant`] keeps this true afterwards.
fn draw_builtin_variant(settings: &gtk::Settings, appearance: Appearance) {
    if told_variant(settings) != appearance {
        tell_variant(settings, appearance);
    }
}

/// Keeps GTK's own theme in the variant it was told when the desktop's
/// colour scheme changes to the other: GTK 4.20 and newer then draw the
/// desktop's, whatever the application asked for.
fn keep_builtin_variant(settings: &gtk::Settings) {
    if settings.find_property(BUILTIN_SCHEME).is_none() {
        return;
    }
    settings.connect_notify_local(Some(BUILTIN_SCHEME), |settings, _| {
        let told = told_variant(settings);
        if desktop_scheme(settings) != told {
            tell_variant(settings, told);
        }
    });
}

/// The variant GTK was told to draw its own theme in.
fn told_variant(settings: &gtk::Settings) -> Appearance {
    if settings.is_gtk_application_prefer_dark_theme() {
        Appearance::Dark
    } else {
        Appearance::Light
    }
}

/// Tells GTK to draw its own theme in the variant of `appearance`.
fn tell_variant(settings: &gtk::Settings, appearance: Appearance) {
    settings.set_gtk_application_prefer_dark_theme(appearance == Appearance::Dark);
}

/// The desktop's colour scheme as GTK 4.20 and newer read it.
fn desktop_scheme(settings: &gtk::Settings) -> Appearance {
    let scheme = settings.property_value(BUILTIN_SCHEME);
    let is_dark = glib::EnumValue::from_value(&scheme).is_some_and(|(_, value)| value.nick() == "dark");
    if is_dark {
        Appearance::Dark
    } else {
        Appearance::Light
    }
}

/// Since GTK 4.16 `gtk-font-rendering` is automatic by default, which
/// ignores the desktop's hinting and places glyphs at fractions of a
/// pixel: small text comes out softer than in GTK 3. Manual rendering
/// follows the desktop's hinting and smoothing, and hinted metrics keep
/// glyphs on whole pixels. GTK 4.14 has no `gtk-font-rendering`, so only
/// the metrics change there. Off, the application's values are reset, so
/// the desktop's own apply again.
fn set_sharp_text(settings: &gtk::Settings, sharp: bool) {
    const RENDERING: &str = "gtk-font-rendering";
    const METRICS: &str = "gtk-hint-font-metrics";
    if !sharp {
        if settings.find_property(RENDERING).is_some() {
            settings.reset_property(RENDERING);
        }
        settings.reset_property(METRICS);
        return;
    }
    let manual = settings
        .find_property(RENDERING)
        .and_then(|property| glib::EnumClass::with_type(property.value_type()))
        .and_then(|rendering| rendering.to_value_by_nick("manual"));
    if let Some(manual) = manual {
        settings.set_property_from_value(RENDERING, &manual);
    }
    settings.set_gtk_hint_font_metrics(true);
}

/// The GTK theme the desktop names for `display` (in XSETTINGS on X11
/// desktops such as Xfce and MATE, from GNOME's key or the portal on
/// Wayland) while the skin keeps GTK's built-in theme forced on it.
///
/// GTK ignores the desktop's name while the application sets its own, so
/// the forced name is released, GTK reads the desktop's name again, and
/// the built-in theme is forced back before anything is drawn.
pub(super) fn desktop_theme_name(display: &gdk::Display) -> Option<String> {
    let settings = gtk::Settings::for_display(display);
    settings.reset_property("gtk-theme-name");
    let name = settings.gtk_theme_name().map(String::from);
    settings.set_gtk_theme_name(Some(BUILTIN_THEME));
    name
}

/// A provider loaded with `css`.
fn provider_with(css: &str) -> gtk::CssProvider {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(css);
    provider
}

/// Adds `provider` to `display` at `layer`.
fn add_to_display(display: &gdk::Display, provider: &gtk::CssProvider, layer: Layer) {
    gtk::style_context_add_provider_for_display(display, provider, layer.priority());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::harness::ThemeGuard;

    /// GTK's own widgets are drawn in the application's appearance on a
    /// desktop of the other colour scheme, and stay so when the desktop's
    /// scheme changes: on a dark desktop, GTK 4.20 and newer drew the name
    /// typed in a rename black on the dark window.
    ///
    /// parity: LOOK-006
    #[gtk::test]
    fn gtks_own_theme_keeps_the_appearance_whatever_the_desktops_scheme() {
        let _theme = ThemeGuard::keep();
        let settings = gtk::Settings::default().expect("GTK tests run on a private display");
        let Some(property) = settings.find_property(BUILTIN_SCHEME) else {
            return; // GTK before 4.20 does not follow the desktop.
        };
        let schemes = glib::EnumClass::with_type(property.value_type()).expect("an enumeration");
        let set_desktop = |nick: &str| {
            let scheme = schemes.to_value_by_nick(nick).expect("a scheme GTK knows");
            settings.set_property_from_value(BUILTIN_SCHEME, &scheme);
        };
        // An entry no rule of the skin colours, and a new one each time: one
        // in no window keeps the colour it was first asked for.
        let text_is_light = || gtk::Entry::new().color().red() > 0.5;
        let before = settings.property_value(BUILTIN_SCHEME);

        for (appearance, is_dark) in [(Appearance::Dark, true), (Appearance::Light, false)] {
            // As the skin is installed: the desktop's scheme is known, then
            // the theme is named.
            settings.set_gtk_application_prefer_dark_theme(false);
            set_desktop("dark");
            settings.set_gtk_theme_name(Some(BUILTIN_THEME));
            draw_builtin_variant(&settings, appearance);
            assert_eq!(text_is_light(), is_dark, "{appearance:?} on a dark desktop");
            keep_builtin_variant(&settings);
            set_desktop("light");
            assert_eq!(
                text_is_light(),
                is_dark,
                "{appearance:?} once the desktop is light"
            );
            set_desktop("dark");
            assert_eq!(
                text_is_light(),
                is_dark,
                "{appearance:?} once the desktop is dark"
            );
        }
        settings.set_property_from_value(BUILTIN_SCHEME, &before);
    }

    /// A detached skin draws on no display, so drawing its palette leaves
    /// the dark variant of the display's GTK settings as it was.
    #[gtk::test]
    fn detached_providers_leave_the_display_settings_alone() {
        let settings = gtk::Settings::default().expect("GTK tests run on a private display");
        let prefers_dark = settings.is_gtk_application_prefer_dark_theme();
        let other_appearance = if prefers_dark {
            Appearance::Light
        } else {
            Appearance::Dark
        };
        Providers::detached().draw_palette(other_appearance);
        assert_eq!(settings.is_gtk_application_prefer_dark_theme(), prefers_dark);
    }
}
