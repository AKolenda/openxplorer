// SPDX-License-Identifier: AGPL-3.0-only
//! The skin's stylesheets: the rules and the two palettes.
//!
//! Ports `v2.0.0:desktop/ui/style.css` as `native/docs/ui-spec.md` refines it.
//! The rules live in `resources/skin/`, one file per region of the
//! window, and refer to colours only by `@ox_*` tokens (or `transparent`).
//! `light.css` and `dark.css` define every token, one palette per
//! appearance, so switching appearance swaps one small provider and never
//! touches the rules.

use super::Appearance;

/// The skin's rules, one stylesheet per region of the window (ui-spec.md
/// §4), in cascade order: later files may override earlier ones, and the
/// narrow-window rules come last.
pub(super) const RULES: &str = concat!(
    include_str!("../../resources/skin/base.css"),
    include_str!("../../resources/skin/icons.css"),
    include_str!("../../resources/skin/title-bar.css"),
    include_str!("../../resources/skin/navigation.css"),
    include_str!("../../resources/skin/command-bar.css"),
    include_str!("../../resources/skin/sidebar.css"),
    include_str!("../../resources/skin/folder-views.css"),
    include_str!("../../resources/skin/search.css"),
    include_str!("../../resources/skin/details-pane.css"),
    include_str!("../../resources/skin/status-bar.css"),
    include_str!("../../resources/skin/picker.css"),
    include_str!("../../resources/skin/landing.css"),
    include_str!("../../resources/skin/menus.css"),
    include_str!("../../resources/skin/dialogs.css"),
    include_str!("../../resources/skin/integration-dialogs.css"),
    include_str!("../../resources/skin/settings.css"),
    include_str!("../../resources/skin/network-dialogs.css"),
    include_str!("../../resources/skin/in-window-dialogs.css"),
    include_str!("../../resources/skin/quick-preview.css"),
    include_str!("../../resources/skin/properties.css"),
    include_str!("../../resources/skin/disk-usage.css"),
    include_str!("../../resources/skin/breakpoints.css"),
);

/// Rules added while the desktop asks for high contrast
/// ([`super::contrast`]).
pub(super) const HIGH_CONTRAST_RULES: &str = include_str!("../../resources/skin/high-contrast.css");

/// The colour tokens of [`Appearance::Light`].
const LIGHT_PALETTE: &str = include_str!("../../resources/light.css");

/// The colour tokens of [`Appearance::Dark`].
const DARK_PALETTE: &str = include_str!("../../resources/dark.css");

/// The palette that draws `appearance`.
pub(super) const fn palette(appearance: Appearance) -> &'static str {
    match appearance {
        Appearance::Light => LIGHT_PALETTE,
        Appearance::Dark => DARK_PALETTE,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;

    use super::super::fonts::css_for_text_size;
    use super::*;
    use crate::text_size::TextSize;

    /// `css` without its comments, which mention tokens in prose.
    fn without_comments(css: &str) -> String {
        let mut code = String::new();
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            code.push_str(&rest[..start]);
            let comment_end = rest[start..].find("*/").map_or(rest.len(), |end| start + end + 2);
            rest = &rest[comment_end..];
        }
        code.push_str(rest);
        code
    }

    /// The `@ox_*` tokens that `css` refers to, including the ones a
    /// palette uses to define others.
    fn referenced_tokens(css: &str) -> BTreeSet<String> {
        let code = without_comments(css);
        code.match_indices("@ox_")
            .map(|(start, _)| token_at(&code, start + 1).to_owned())
            .collect()
    }

    /// The tokens `palette` defines with `@define-color`.
    fn defined_tokens(palette: &str) -> BTreeSet<String> {
        palette
            .lines()
            .filter_map(|line| line.strip_prefix("@define-color "))
            .map(|definition| token_at(definition, 0).to_owned())
            .collect()
    }

    /// The token name that starts at `start` in `css`.
    fn token_at(css: &str, start: usize) -> &str {
        let rest = &css[start..];
        let end = rest
            .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
            .unwrap_or(rest.len());
        &rest[..end]
    }

    #[test]
    fn both_palettes_define_the_same_tokens() {
        let light = defined_tokens(palette(Appearance::Light));
        let dark = defined_tokens(palette(Appearance::Dark));
        assert!(light.len() > 40, "the palette defines the spec's tokens");
        assert_eq!(light, dark);
    }

    /// GTK drops a rule whose colour names an undefined token, so a typo
    /// would silently leave a control unstyled in one appearance.
    #[test]
    fn every_token_the_skin_uses_is_defined_in_both_palettes() {
        let rules_use: BTreeSet<_> = referenced_tokens(RULES)
            .union(&referenced_tokens(HIGH_CONTRAST_RULES))
            .cloned()
            .collect();
        assert!(rules_use.contains("ox_accent"), "the scan finds tokens");
        for appearance in [Appearance::Light, Appearance::Dark] {
            let defined = defined_tokens(palette(appearance));
            let palette_uses = referenced_tokens(palette(appearance));
            let missing: Vec<_> = rules_use
                .union(&palette_uses)
                .filter(|token| !defined.contains(*token))
                .collect();
            assert!(missing.is_empty(), "{appearance:?} lacks {missing:?}");
        }
    }

    /// The "…" menu's blue is Windows 11's: the accent blue #0078d4 in the
    /// light theme and its dark-theme accent fill #60cdff in the dark one,
    /// as Windows draws its command glyphs (CMD-007).
    ///
    /// parity: CMD-007
    #[test]
    fn the_command_blue_is_windows_in_each_theme() {
        let defined = |appearance| {
            palette(appearance)
                .lines()
                .find_map(|line| line.trim().strip_prefix("@define-color ox_command_blue "))
                .map(|value| value.trim_end_matches(';').trim().to_lowercase())
        };
        assert_eq!(defined(Appearance::Light).as_deref(), Some("#0078d4"));
        assert_eq!(defined(Appearance::Dark).as_deref(), Some("#60cdff"));
    }

    /// The compact (Windows 11) menu's edge is Windows': in the dark theme
    /// a light 1-pixel line, #3b3b3b (luminance 59) around the #2c2c2c
    /// fill, measured on Windows 11 at 1x (reference/ref-04 and ref-06);
    /// in the light theme the flyouts' faint line as before. Only the
    /// compact menus take it: Windows draws the command bar's and the
    /// classic menu's edges otherwise (ref-05, ref-08, ref-10).
    ///
    /// parity: CMD-008
    #[test]
    fn the_compact_menus_edge_is_windows_in_each_theme() {
        let defined = |appearance, token: &str| {
            palette(appearance)
                .lines()
                .find_map(|line| {
                    line.trim()
                        .strip_prefix(&format!("@define-color {token} "))
                        .map(str::to_owned)
                })
                .map(|value| {
                    let value = value.split("/*").next().unwrap_or_default();
                    value.trim().trim_end_matches(';').trim().to_lowercase()
                })
        };
        assert_eq!(defined(Appearance::Dark, "ox_flyout").as_deref(), Some("#2c2c2c"));
        assert_eq!(
            defined(Appearance::Dark, "ox_compact_menu_stroke").as_deref(),
            Some("#3b3b3b")
        );
        assert_eq!(
            defined(Appearance::Light, "ox_compact_menu_stroke"),
            defined(Appearance::Light, "ox_flyout_stroke")
        );
        let rules = without_comments(RULES);
        assert!(
            rules.contains("popover.ox-menu.compact > contents { border-color: @ox_compact_menu_stroke; }"),
            "the compact menus draw it"
        );
    }

    /// Home's Quick access tiles fill as Windows 11's do in the dark theme
    /// (ref-39 and ref-40, measured by script): a #272727 box with a
    /// 2-pixel #343434 edge under the pointer, and the same box with a
    /// 2-pixel #4cc2ff edge when selected. The light theme keeps the item
    /// colours, as no light reference was measured.
    ///
    /// parity: HOME-013
    #[test]
    fn homes_tiles_fill_as_windows_in_the_dark_theme() {
        let defined = |appearance, token: &str| {
            palette(appearance)
                .lines()
                .find_map(|line| {
                    line.trim()
                        .strip_prefix(&format!("@define-color {token} "))
                        .map(str::to_owned)
                })
                .map(|value| {
                    let value = value.split("/*").next().unwrap_or_default();
                    value.trim().trim_end_matches(';').trim().to_lowercase()
                })
        };
        let dark: Vec<Option<String>> = [
            "ox_home_tile_hover",
            "ox_home_tile_hover_stroke",
            "ox_home_tile_selected",
            "ox_home_tile_selected_stroke",
        ]
        .iter()
        .map(|token| defined(Appearance::Dark, token))
        .collect();
        assert_eq!(
            dark,
            ["#272727", "#343434", "#272727", "#4cc2ff"].map(|value| Some(value.to_owned()))
        );
        let rules = without_comments(RULES);
        for rule in [
            "flowbox.home-tiles > flowboxchild:hover { background-color: @ox_home_tile_hover; border-color: @ox_home_tile_hover_stroke; }",
            "flowbox.home-tiles > flowboxchild:selected { background-color: @ox_home_tile_selected; border-color: @ox_home_tile_selected_stroke; }",
        ] {
            assert!(rules.contains(rule), "the skin has {rule}");
        }
    }

    /// A colour written into a rule would not follow the appearance.
    #[test]
    fn the_rules_name_colours_only_by_token() {
        for rules in [RULES, HIGH_CONTRAST_RULES] {
            let code = without_comments(rules);
            let raw = raw_colours(&code);
            assert!(raw.is_empty(), "raw colours in the skin: {raw:?}");
        }
        let written = raw_colours("a { color: alpha(white, .7); background: #c42b1c; }");
        assert_eq!(written, ["white", "#c42b1c"], "the scan finds raw colours");
    }

    /// The colour keywords and hex colours `code` writes out instead of
    /// naming a token.
    fn raw_colours(code: &str) -> Vec<&str> {
        let words = code.split(|character: char| {
            !(character.is_ascii_alphanumeric() || character == '#' || character == '_')
        });
        words
            .filter(|word| is_colour_keyword(word) || is_hex_colour(word))
            .collect()
    }

    /// `black`, `white` or a CSS function that spells a colour out.
    fn is_colour_keyword(word: &str) -> bool {
        matches!(word, "black" | "white" | "rgb" | "rgba" | "hsl" | "hsla")
    }

    /// `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
    fn is_hex_colour(word: &str) -> bool {
        let Some(digits) = word.strip_prefix('#') else {
            return false;
        };
        let is_colour_length = matches!(digits.len(), 3 | 4 | 6 | 8);
        is_colour_length && digits.chars().all(|digit| digit.is_ascii_hexdigit())
    }

    #[test]
    fn every_palette_token_is_used() {
        let light = palette(Appearance::Light);
        let used: BTreeSet<_> = referenced_tokens(RULES)
            .union(&referenced_tokens(light))
            .cloned()
            .collect();
        let unused: Vec<_> = defined_tokens(light)
            .into_iter()
            .filter(|token| !used.contains(token))
            .collect();
        assert!(unused.is_empty(), "nothing uses {unused:?}");
    }

    #[test]
    fn the_palettes_keep_the_content_and_tint_the_strip_as_mica_alt() {
        assert!(palette(Appearance::Light).contains("@define-color ox_bg #ffffff;"));
        assert!(palette(Appearance::Dark).contains("@define-color ox_bg #191919;"));
        assert!(palette(Appearance::Light).contains("@define-color ox_title #f3f3f3;"));
        assert!(palette(Appearance::Dark).contains("@define-color ox_title #202020;"));
    }

    /// Loads `css` into a provider and returns GTK's parsing errors.
    fn parsing_errors(css: &str) -> Vec<String> {
        let provider = gtk::CssProvider::new();
        let errors = Rc::new(RefCell::new(Vec::new()));
        let collected = Rc::clone(&errors);
        provider.connect_parsing_error(move |_, section, error| {
            collected.borrow_mut().push(format!("{section}: {error}"));
        });
        provider.load_from_string(css);
        errors.take()
    }

    /// Focused controls draw a 2px ring inside them; the file list draws
    /// none around itself. The focused row, tile or navigation pane entry
    /// draws Windows 11's two-tone ring instead, 2px dark outside 1px
    /// light, apart from the selection's fill, and the file list's focused
    /// row or tile a 1px outline after a click, as Windows 11's Details
    /// view does while the list has the keyboard.
    ///
    /// parity: ACC-009
    #[test]
    fn focus_rings_sit_on_controls_and_items_not_around_the_file_list() {
        let code = without_comments(RULES);
        let item_ring = "{\n  outline: 2px solid @ox_item_focus_outer;\n  outline-offset: -2px;\n  \
                         box-shadow: inset 0 0 0 3px @ox_item_focus_inner;\n}";
        // A row or tile being renamed draws no ring or outline round its
        // name field (OPS-012), so the file list's rules leave it out.
        let item_rings = [
            "columnview.files > listview > row:focus-visible:not(.renaming)",
            "gridview.files > child:focus-visible:not(.renaming)",
            ".sidebar list.places > row:focus-visible",
            ".folder-tree listview > row:focus-visible",
        ]
        .map(|item| format!("{item} {item_ring}"));
        let item_outlines = [
            "columnview.files > listview > row.keyboard-in:focus:not(:focus-visible):not(.file-drop-active):not(.renaming)",
            "gridview.files > child.keyboard-in:focus:not(:focus-visible):not(.file-drop-active):not(.renaming)",
        ]
        .map(|item| {
            format!("{item} {{ outline: 1px solid @ox_item_focus_outer; outline-offset: -1px; }}")
        });
        let control_rings = [
            "window.ox button:focus-visible { outline: 2px solid @ox_focus_outer; outline-offset: -2px; }",
            ".tab:focus-visible { outline: 2px solid @ox_focus_outer; outline-offset: -2px; }",
            "paned.workspace > separator.keyboard-focus",
        ]
        .map(str::to_owned);
        for rule in item_rings.iter().chain(&item_outlines).chain(&control_rings) {
            assert!(code.contains(rule.as_str()), "{rule}");
        }
        assert!(
            !code.contains("columnview.files:focus"),
            "no ring around the list"
        );
        assert!(!code.contains("gridview.files:focus"), "no ring around the tiles");
    }

    /// parity: ACC-011, SIDE-003
    #[test]
    fn higher_contrast_thickens_drop_outlines_and_outlines_the_open_place() {
        let code = without_comments(HIGH_CONTRAST_RULES);
        for rule in [
            ".sidebar list.places > row:selected { outline: 1px solid @ox_accent; outline-offset: -1px; }",
            ".sidebar list.places > row.file-drop-active { box-shadow: inset 0 0 0 3px @ox_accent; }",
            ".sidebar list.places > row.drop-before { box-shadow: inset 0 3px @ox_accent; }",
            ".tab.file-drop-active { outline-width: 3px; outline-offset: -3px; }",
            "box-shadow: inset 0 0 0 2px @ox_focus_outer; }",
            "outline: 2px solid @ox_text;\n  outline-offset: -2px;\n  box-shadow: inset 0 0 0 3px @ox_bg;",
            "gridview.files > child.keyboard-in:focus:not(:focus-visible):not(.file-drop-active) { outline: 2px solid @ox_text; outline-offset: -2px; }",
        ] {
            assert!(code.contains(rule), "{rule}");
        }
    }

    /// High contrast rings a focused tile, Content row or icon once, on
    /// its cell or box: the high-contrast provider outranks the base rule
    /// that clears the ring of the grid's slot around it, so it clears it
    /// too, after the ring it gives every slot.
    ///
    /// parity: ACC-011, VIEW-071
    #[test]
    fn high_contrast_rings_a_tile_or_content_row_once() {
        let code = without_comments(HIGH_CONTRAST_RULES);
        let generic = code
            .find("gridview.files > child:focus-visible,")
            .expect("every slot gets the high-contrast ring");
        let cleared = code
            .find("gridview.files.tiles > child:focus-visible,\ngridview.files.content > child:focus-visible,\ngridview.files.icon-groups > child:focus-visible { outline: none; box-shadow: none; }")
            .expect("Tiles, Content and the icon sizes clear the slot's ring");
        assert!(cleared > generic, "the clearing rule comes after the ring");
        assert!(code.contains("gridview.files.tiles > child:focus-visible > .item-cell:not(.group-slot)"));
    }

    /// File Explorer draws nothing at a scrolled edge, so the skin clears
    /// GTK's overshoot (a dark band with a soft glow on the edge of a list
    /// scrolled past its end, which lingered beside the Details pane and
    /// on Home while scrolling with nowhere left to go) and undershoot in
    /// every scrolling area, in each direction and background property,
    /// and no other rule, the high-contrast ones included, draws them
    /// again (#573, #592).
    #[test]
    fn scrolled_edges_draw_no_glow() {
        let code = without_comments(RULES);
        let cleared = rule_starting(
            &code,
            "scrolledwindow > overshoot.top,\nscrolledwindow > overshoot.bottom,",
        );
        for declaration in [
            "background: none;",
            "background-image: none;",
            "background-color: transparent;",
            "background-size: auto;",
            "background-position: 0% 0%;",
            "background-repeat: repeat;",
            "border: none;",
            "box-shadow: none;",
        ] {
            assert!(cleared.contains(declaration), "{declaration}");
        }
        for edge in ["overshoot", "undershoot"] {
            for side in ["top", "bottom", "left", "right"] {
                let selector = format!("scrolledwindow > {edge}.{side}");
                assert!(cleared.contains(&selector), "{selector}");
                assert_eq!(
                    code.matches(&selector).count(),
                    1,
                    "only the clearing rule names {selector}"
                );
            }
            assert!(!without_comments(HIGH_CONTRAST_RULES).contains(edge), "{edge}");
        }
    }

    #[gtk::test]
    fn every_stylesheet_parses_without_errors() {
        let text_sizes = TextSize::all().map(css_for_text_size);
        let sheets = [RULES, HIGH_CONTRAST_RULES, LIGHT_PALETTE, DARK_PALETTE]
            .into_iter()
            .map(str::to_owned)
            .chain(text_sizes);
        for sheet in sheets {
            let errors = parsing_errors(&sheet);
            assert!(errors.is_empty(), "{errors:#?}");
        }
    }

    /// The rule in `code` that starts with `selector`, up to its closing
    /// brace.
    fn rule_starting<'a>(code: &'a str, selector: &str) -> &'a str {
        let start = code
            .find(selector)
            .unwrap_or_else(|| panic!("a rule for {selector}"));
        let end = code[start..].find('}').expect("the rule ends");
        &code[start..start + end]
    }

    /// The status bar's text and its "|" dividers are in the theme's text
    /// color, as Windows 11 draws "328 items |" (measured, dark: text
    /// (222,222,222), divider (247,247,247)), not dimmed; the high-contrast
    /// palette's text color follows from the same token.
    ///
    /// parity: VIEW-050
    #[test]
    fn the_status_bar_text_and_dividers_use_the_text_color() {
        let code = without_comments(RULES);
        let bar = rule_starting(&code, ".statusbar {");
        assert!(bar.contains("color: @ox_text;"), "{bar}");
        let divider = rule_starting(&code, ".statusbar separator.selection-divider {");
        assert!(divider.contains("background-color: @ox_text;"), "{divider}");
    }

    /// "Hide expand arrows" (SIDE-032) hides the navigation pane's arrows,
    /// the chevrons of This PC and Network and the folder tree's, until
    /// the pointer is over the pane or keyboard focus is in it, as Windows
    /// does. The file list's arrows are the Expandable folders switch's.
    ///
    /// parity: SIDE-032
    #[test]
    fn the_skin_hides_the_navigation_panes_expand_arrows() {
        let code = without_comments(RULES);
        let hidden = rule_starting(&code, "window.hide-expand-arrows .sidebar .side-expander,");
        assert!(hidden.contains("window.hide-expand-arrows .sidebar .folder-tree treeexpander expander {"));
        assert!(hidden.contains("opacity: 0;"));
        // The pointer is tracked by the pane's motion controller, not by
        // GTK's :hover state on the pane, whose spread to a hovered row's
        // ancestors changed across GTK 4 versions.
        assert!(!code.contains(".sidebar:hover"), "no :hover on the pane");
        let revealed = rule_starting(
            &code,
            "window.hide-expand-arrows .sidebar.pointer-over .side-expander,",
        );
        for selector in [
            "window.hide-expand-arrows .sidebar.pointer-over .folder-tree treeexpander expander,",
            "window.hide-expand-arrows .sidebar:focus-within .side-expander,",
            "window.hide-expand-arrows .sidebar:focus-within .folder-tree treeexpander expander {",
        ] {
            assert!(revealed.contains(selector), "{selector}");
        }
        assert!(revealed.contains("opacity: 1;"));
        assert!(
            !code.contains("window.hide-expand-arrows columnview"),
            "the file list keeps its arrows"
        );
    }

    /// The chevrons of This PC and Network have their own highlight, a
    /// step past the row's (SIDE-033).
    ///
    /// parity: SIDE-033
    #[test]
    fn the_section_chevrons_have_their_own_highlight() {
        let code = without_comments(RULES);
        let hover = rule_starting(&code, "window.ox .sidebar button.side-expander:hover {");
        assert!(hover.contains("background-color: @ox_pressed;"));
    }
}
