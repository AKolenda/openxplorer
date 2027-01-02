// SPDX-License-Identifier: AGPL-3.0-only
//! The mouse wheel moves the lists by whole rows, as Windows 11 File
//! Explorer does (VIEW-077): one notch goes three rows on, two of Extra
//! large icons, or one column of List, whose plain wheel GTK leaves unused,
//! and a row or column then starts at the view's edge.
//!
//! GTK scrolls a notch by a distance that follows from the view's height
//! alone, so rows stopped cut off at every other place. Measured on Windows
//! 11 26200.9974 (2026-12-28), which moves at once, without an animation, as
//! this does.
//!
//! Only a mouse's whole notches count. A touchpad and a wheel that reports
//! parts of a notch keep GTK's smooth scrolling, and Ctrl (zoom) and Shift
//! (sideways) keep theirs.
//!
//! A notch is carried out in the next frame, before GTK lays it out: the
//! rows' places are those of the last layout, so several notches in one
//! frame add up instead of reading places that are out of date, and nothing
//! is drawn later than it would be. GTK gives a list no way to ask for its
//! rows' places and lays out only those on screen, so the places come from
//! these rows' widgets; a row above them is scrolled to by its number in the
//! list, which GTK puts right at the edge, and one further below than the
//! view shows takes another frame.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, graphene};

/// The rows a notch moves, as Windows' default; Extra large icons move
/// [`EXTRA_LARGE_ROWS_PER_NOTCH`], List one column.
pub(crate) const ROWS_PER_NOTCH: u32 = 3;
pub(crate) const EXTRA_LARGE_ROWS_PER_NOTCH: u32 = 2;

/// How long after a part of a notch a whole one still belongs to a wheel
/// that turns in fine steps, in milliseconds: quick turns add up to whole
/// ones now and then.
const FINE_WHEEL_MEMORY: u32 = 500;

/// How far off a place may be and still count as the same, in pixels.
const SLACK: f64 = 0.5;

/// A line of a view: a row, a heading, a row of tiles or a column of List.
#[derive(Debug, Clone)]
pub(crate) struct Line {
    /// Where it starts and ends along the scroll, from the view's visible
    /// edge.
    pub(crate) start: f64,
    pub(crate) end: f64,
    /// How many items it holds, and the widget of its first.
    pub(crate) items: u32,
    pub(crate) first: gtk::Widget,
}

/// A view the wheel scrolls by its lines.
pub(crate) trait WheelView: 'static {
    /// The widget the lines are laid out in, which starts at the edge a
    /// line stops at.
    fn area(&self) -> Option<gtk::Widget>;
    /// The widgets of the lines; those GTK has not laid out are left out.
    fn items(&self) -> Vec<gtk::Widget>;
    /// The adjustment the view scrolls along.
    fn adjustment(&self) -> Option<gtk::Adjustment>;
    /// How many lines a notch moves.
    fn lines_per_notch(&self) -> u32;
    /// Whether the lines are columns side by side.
    fn is_sideways(&self) -> bool {
        false
    }
    /// How many lines come before the first of `lines`, if that is known.
    fn lines_before(&self, lines: &[Line]) -> Option<u32>;
    /// The user scrolls: whatever still puts the view back somewhere, as
    /// after Back, lets it go.
    fn let_go(&self) {}
    /// Scrolls up until the view's line number `line`, of as many items as
    /// `lines` have, starts at the edge.
    fn scroll_up_to(&self, _line: u32, _lines: &[Line]) {}
}

/// What a wheel event asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Turn {
    /// So many whole notches of a mouse wheel.
    Notches(f64),
    /// A part of a notch, of a wheel that turns in fine steps.
    Fine(f64),
    /// Nothing for this module: a touchpad's fingers.
    Fingers,
}

/// How a wheel event came: the direction GDK names, and what its distance is
/// counted in.
type Kind = (gdk::ScrollDirection, gdk::ScrollUnit);

/// What an event of `kind` that turns the wheel by `delta` notches asks for.
///
/// GDK names no direction ([`gdk::ScrollDirection::Smooth`]) for touchpads,
/// and on X11 none for many mice either. Pixels
/// ([`gdk::ScrollUnit::Surface`]) are a touchpad's alone; in notches, as on
/// X11, a whole one is a mouse's and a part of one is taken for a touchpad's,
/// which X11 does not tell apart; none at all is fingers that go the other
/// way. `since_fine` is how long ago the last part
/// of a notch came, in milliseconds.
fn turn_of(kind: Kind, delta: f64, since_fine: Option<u32>) -> Turn {
    let is_part = is_part_of_a_notch(delta) || since_fine.is_some_and(|ago| ago < FINE_WHEEL_MEMORY);
    match kind {
        (gdk::ScrollDirection::Smooth, unit)
            if is_part || delta.abs() < 0.5 || unit != gdk::ScrollUnit::Wheel =>
        {
            Turn::Fingers
        }
        _ if is_part => Turn::Fine(delta),
        _ => Turn::Notches(delta.round()),
    }
}

/// Whether `delta` is no whole number of notches.
fn is_part_of_a_notch(delta: f64) -> bool {
    (delta - delta.round()).abs() > 1e-6
}

/// Where some lines on from the one at the edge are, among those known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// This line of those known, or one before (negative) or after them.
    Line(i64),
    /// The line at the edge, or up the one before it, is longer than the
    /// view: whole lines would skip a part of it.
    LineTooLong,
}

/// The line that starts at the edge `notches` later, where one moves
/// `per_notch` lines, but never past what a `page` shows. `places` are the
/// starts and ends of the lines on screen, or of all of them. From a view
/// that stopped inside a line, as at the end of a list, the first notch
/// goes to the nearest line's edge, up to half a line more or less far.
fn target(places: &[(f64, f64)], page: f64, notches: f64, per_notch: u32) -> Target {
    let down = notches > 0.0;
    let at = if down {
        places.iter().rposition(|(start, _)| *start <= SLACK).unwrap_or(0)
    } else {
        places
            .iter()
            .position(|(start, _)| *start >= -SLACK)
            .unwrap_or(places.len())
    };
    // Where the lines on the way are; one that is out of sight counts as
    // long as the longest on screen.
    let longest = places.iter().map(|(start, end)| end - start).fold(1.0, f64::max);
    // The line the notch goes over: the one at the edge, or up the one before.
    let over = if down { Some(at) } else { at.checked_sub(1) };
    let over = over.and_then(|line| places.get(line));
    if over.map_or(longest, |(start, end)| end - start) > page + SLACK {
        return Target::LineTooLong;
    }
    let place_of = |line: usize| {
        places.get(line).map(|(start, _)| *start).or_else(|| {
            let (_, end) = places.last()?;
            (line == places.len()).then_some(*end)
        })
    };
    let from = place_of(at).unwrap_or(0.0);
    let length_of = |lines: u32| {
        let count = usize::try_from(lines).unwrap_or(1);
        let to = if down {
            place_of(at + count)
        } else {
            at.checked_sub(count).and_then(place_of)
        };
        to.map_or(f64::from(lines) * longest, |to| (to - from).abs())
    };
    // The most lines that leave none unseen.
    let lines = (2..=per_notch)
        .take_while(|lines| length_of(*lines) <= page + SLACK)
        .last()
        .unwrap_or(1);
    // How much of the line at the edge the notch would leave out, and
    // whether one line further leaves none unseen.
    let short = if down { -from } else { from }.max(0.0);
    let line_length = places.get(if down { at } else { at.saturating_sub(1) });
    let line_length = line_length.map_or(longest, |(start, end)| end - start);
    let further = length_of(lines + 1) - short <= page + SLACK;
    let at = i64::try_from(at).unwrap_or(0);
    let at = match (short > line_length / 2.0 && further, down) {
        (false, _) => at,
        (true, true) => at + 1,
        (true, false) => at - 1,
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a wheel turns a few notches at a time"
    )]
    let notches = notches as i64;
    Target::Line(at + notches * i64::from(lines))
}

/// The lines `items` stand in, by where they start.
fn lines_of(view: &impl WheelView, area: &gtk::Widget, page: f64) -> Vec<Line> {
    let sideways = view.is_sideways();
    let flipped = is_flipped(view, area);
    let padding = padding_of(area, sideways, flipped);
    let mut places: Vec<Line> = Vec::new();
    for item in view.items() {
        // GTK hides a list's rows outside the view and lays them out no
        // more. A menu of the list is a child of it, but no row.
        if !item.is_child_visible() || item.is::<gtk::Popover>() {
            continue;
        }
        let Some(bounds) = item.compute_bounds(area) else {
            continue;
        };
        // GTK's place for an item includes its margin, its bounds do not.
        // A group's heading has another one than a row.
        let (start, end) = extent(&bounds, margin_of(&item), sideways, flipped, page);
        places.push(Line {
            start: start + padding,
            end: end + padding,
            items: 1,
            first: item,
        });
    }
    // A view may keep its widgets in another order than it shows them.
    places.sort_by(|one, other| one.start.total_cmp(&other.start));
    let mut lines: Vec<Line> = Vec::new();
    for place in places {
        match lines.last_mut() {
            Some(line) if place.start - line.start <= SLACK => {
                line.end = line.end.max(place.end);
                line.items += 1;
            }
            _ => lines.push(place),
        }
    }
    lines
}

/// The CSS padding of `area` before its first line. GTK measures from
/// inside it, but the end of the line before still shows there.
fn padding_of(area: &gtk::Widget, sideways: bool, flipped: bool) -> f64 {
    #[expect(deprecated, reason = "GTK 4.14 offers no other way to read a CSS padding")]
    let padding = area.style_context().padding();
    f64::from(match (sideways, flipped) {
        (false, _) => padding.top(),
        (true, false) => padding.left(),
        (true, true) => padding.right(),
    })
}

/// The CSS margin of `item`.
fn margin_of(item: &gtk::Widget) -> gtk::Border {
    #[expect(deprecated, reason = "GTK 4.14 offers no other way to read a CSS margin")]
    item.style_context().margin()
}

/// Where `bounds` with `margin` start and end along the scroll, from the
/// edge the view starts at, which is the right one when `flipped`.
fn extent(
    bounds: &graphene::Rect,
    margin: gtk::Border,
    sideways: bool,
    flipped: bool,
    page: f64,
) -> (f64, f64) {
    let (at, length, before, after) = if sideways {
        (bounds.x(), bounds.width(), margin.left(), margin.right())
    } else {
        (bounds.y(), bounds.height(), margin.top(), margin.bottom())
    };
    let start = f64::from(at) - f64::from(before);
    let end = f64::from(at) + f64::from(length) + f64::from(after);
    if flipped {
        (page - end, page - start)
    } else {
        (start, end)
    }
}

/// Whether the view starts at its right edge, as List does in a language
/// written from right to left: GTK turns its adjustment round then.
fn is_flipped(view: &impl WheelView, area: &gtk::Widget) -> bool {
    view.is_sideways() && area.direction() == gtk::TextDirection::Rtl
}

/// How far `adjustment` is from where the view starts, and how far it can
/// go.
fn offset_of(adjustment: &gtk::Adjustment, flipped: bool) -> (f64, f64) {
    let furthest = (adjustment.upper() - adjustment.page_size()).max(0.0);
    let value = adjustment.value();
    (if flipped { furthest - value } else { value }, furthest)
}

/// Puts the view `offset` from where it starts, or as far as it goes.
fn go_to(adjustment: &gtk::Adjustment, flipped: bool, offset: f64) {
    let (_, furthest) = offset_of(adjustment, flipped);
    let offset = offset.clamp(0.0, furthest);
    adjustment.set_value(if flipped { furthest - offset } else { offset });
}

/// What starts at the view's edge after a move.
#[derive(Debug, Clone)]
enum Meets {
    /// The line with this widget.
    Start(gtk::Widget),
    /// The line after the one with this widget.
    End(gtk::Widget),
    /// The line GTK put right after the view's padding.
    Padded,
}

/// The wheel of one view.
struct RowWheel<V> {
    view: V,
    /// The notches turned since the last frame.
    notches: Cell<f64>,
    /// The lines still to go beyond those on screen at the last frame.
    owed: Cell<i64>,
    /// Set while a frame is to carry them out.
    waits: Cell<bool>,
    /// When the wheel last turned by a part of a notch.
    last_fine: Cell<Option<u32>>,
    /// What is to meet the edge once the last move is laid out.
    meets: RefCell<Option<Meets>>,
    /// Set while a layout is waited for to do so.
    waits_for_layout: Cell<bool>,
}

/// Moves `view`, which `scroller` scrolls, by whole lines with the wheel.
pub(crate) fn scroll_by_rows(scroller: &gtk::ScrolledWindow, view: impl WheelView) {
    let row_wheel = Rc::new(RowWheel {
        view,
        notches: Cell::new(0.0),
        owed: Cell::new(0),
        waits: Cell::new(false),
        last_fine: Cell::new(None),
        meets: RefCell::new(None),
        waits_for_layout: Cell::new(false),
    });
    // Added after the scroller's own controller, it hears of the wheel
    // first, and what it leaves alone goes on to GTK's.
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.connect_scroll(move |wheel, _, delta| {
        let keys = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;
        let event = wheel
            .current_event()
            .and_then(|event| event.downcast::<gdk::ScrollEvent>().ok());
        let (Some(event), false) = (event, wheel.current_event_state().intersects(keys)) else {
            return glib::Propagation::Proceed;
        };
        row_wheel.turned((event.direction(), event.unit()), delta, event.time())
    });
    scroller.add_controller(wheel);
}

impl<V: WheelView> RowWheel<V> {
    /// The wheel turned by `delta` notches at `time`.
    fn turned(self: &Rc<Self>, kind: Kind, delta: f64, time: u32) -> glib::Propagation {
        let (Some(area), Some(adjustment)) = (self.view.area(), self.view.adjustment()) else {
            return glib::Propagation::Proceed;
        };
        if delta == 0.0 || adjustment.upper() <= adjustment.page_size() {
            return glib::Propagation::Proceed;
        }
        let since_fine = self.last_fine.get().map(|last| time.wrapping_sub(last));
        let turn = turn_of(kind, delta, since_fine);
        if turn != Turn::Fingers {
            self.view.let_go();
        }
        match turn {
            Turn::Fingers => {
                // A whole notch among a touchpad's parts of one is its own.
                if kind.1 == gdk::ScrollUnit::Wheel {
                    self.last_fine.set(Some(time));
                }
                glib::Propagation::Proceed
            }
            Turn::Fine(delta) => {
                self.last_fine.set(Some(time));
                if !self.view.is_sideways() {
                    return glib::Propagation::Proceed;
                }
                // GTK scrolls down only, so List moves by as much of a
                // column as the wheel turned of a notch.
                let page = adjustment.page_size();
                let lines = lines_of(&self.view, &area, page);
                let column = lines.first().map_or(0.0, |line| line.end - line.start);
                let flipped = is_flipped(&self.view, &area);
                let (offset, _) = offset_of(&adjustment, flipped);
                go_to(&adjustment, flipped, offset + delta * column);
                glib::Propagation::Stop
            }
            Turn::Notches(notches) => {
                self.last_fine.set(None);
                self.notches.set(self.notches.get() + notches);
                self.move_in_the_next_frame(&area);
                glib::Propagation::Stop
            }
        }
    }

    /// Carries out the notches in the update phase of the next frame,
    /// which GDK runs before it lays that frame out.
    fn move_in_the_next_frame(self: &Rc<Self>, area: &gtk::Widget) {
        if self.waits.replace(true) {
            return;
        }
        let row_wheel = Rc::clone(self);
        area.add_tick_callback(move |area, _| {
            row_wheel.waits.set(false);
            row_wheel.move_now(area);
            if row_wheel.owed.get() == 0 {
                return glib::ControlFlow::Break;
            }
            row_wheel.waits.set(true);
            glib::ControlFlow::Continue
        });
    }

    /// Has `meets` meet the edge once GTK has laid the view out, still in
    /// this frame, as GDK then lays it out again before it draws. GTK
    /// scrolls up until a line starts inside the padding; and further down
    /// it may only now make a line it took for longer or shorter, as a
    /// group's heading among tiles, which moves the lines above it.
    fn meet_the_edge_once_laid_out(self: &Rc<Self>, area: &gtk::Widget, meets: Meets) {
        let Some(clock) = area.frame_clock() else {
            return;
        };
        self.meets.replace(Some(meets));
        if self.waits_for_layout.replace(true) {
            return;
        }
        let row_wheel = Rc::downgrade(self);
        let area = area.downgrade();
        let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
        let own = Rc::clone(&handler);
        let id = clock.connect_closure(
            "layout",
            true,
            glib::closure_local!(move |clock: gdk::FrameClock| {
                if let Some(id) = own.take() {
                    clock.disconnect(id);
                }
                let Some(row_wheel) = row_wheel.upgrade() else {
                    return;
                };
                row_wheel.waits_for_layout.set(false);
                let meets = row_wheel.meets.take();
                if let (Some(area), Some(meets)) = (area.upgrade(), meets) {
                    row_wheel.meet_the_edge(&area, &meets);
                }
            }),
        );
        handler.set(Some(id));
    }

    /// Moves `meets` to the edge, if it is not there.
    fn meet_the_edge(&self, area: &gtk::Widget, meets: &Meets) {
        let Some(adjustment) = self.view.adjustment() else {
            return;
        };
        let (sideways, page) = (self.view.is_sideways(), adjustment.page_size());
        let flipped = is_flipped(&self.view, area);
        let padding = padding_of(area, sideways, flipped);
        let place = |item: &gtk::Widget| {
            let bounds = item.compute_bounds(area).filter(|_| item.is_child_visible())?;
            Some(extent(&bounds, margin_of(item), sideways, flipped, page))
        };
        let off = match meets {
            Meets::Start(item) => place(item).map(|(start, _)| start + padding),
            Meets::End(item) => place(item).map(|(_, end)| end + padding),
            Meets::Padded => lines_of(&self.view, area, page)
                .iter()
                .find(|line| (line.start - padding).abs() <= SLACK)
                .map(|line| line.start),
        };
        if let Some(off) = off.filter(|off| off.abs() > SLACK) {
            let (offset, _) = offset_of(&adjustment, flipped);
            go_to(&adjustment, flipped, offset + off);
        }
    }

    /// Moves the view by the notches turned and the lines still owed.
    fn move_now(self: &Rc<Self>, area: &gtk::Widget) {
        let notches = self.notches.take();
        let owed = self.owed.take();
        // At the end of a list nothing moves, so nothing was laid out: what
        // was to meet the edge then is not what this move is for.
        self.meets.take();
        let Some(adjustment) = self.view.adjustment().filter(|_| area.is_mapped()) else {
            return;
        };
        let page = adjustment.page_size();
        let lines = lines_of(&self.view, area, page);
        let places: Vec<(f64, f64)> = lines.iter().map(|line| (line.start, line.end)).collect();
        let flipped = is_flipped(&self.view, area);
        let (offset, furthest) = offset_of(&adjustment, flipped);
        let line = if notches == 0.0 {
            // The view stopped at a line, whichever way it goes on.
            match target(&places, page, 1.0, 1) {
                Target::Line(next) => next - 1 + owed,
                Target::LineTooLong => return,
            }
        } else {
            match target(&places, page, notches, self.view.lines_per_notch()) {
                Target::Line(line) => line + owed,
                Target::LineTooLong => {
                    // GTK's own distance.
                    go_to(&adjustment, flipped, offset + notches * page.powf(2.0 / 3.0));
                    return;
                }
            }
        };
        let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
            return;
        };
        if let Some(there) = usize::try_from(line).ok().filter(|line| *line > 0) {
            if let Some(there) = lines.get(there) {
                go_to(&adjustment, flipped, offset + there.start);
                self.meet_the_edge_once_laid_out(area, Meets::Start(there.first.clone()));
            } else if offset + last.end >= furthest + page - 1.0 {
                go_to(&adjustment, flipped, furthest);
            } else {
                // The rows further on are laid out for the next frame.
                go_to(&adjustment, flipped, offset + last.end);
                self.meet_the_edge_once_laid_out(area, Meets::End(last.first.clone()));
                let known = i64::try_from(lines.len()).unwrap_or(i64::MAX);
                self.owed.set(line - known);
            }
            return;
        }
        match self.view.lines_before(&lines).map(i64::from) {
            Some(before) if before + line <= 0 => {
                go_to(&adjustment, flipped, 0.0);
                // GTK keeps the end of a first row it had not measured in
                // place, not its start, unless it is told to show the row.
                self.view.scroll_up_to(0, &lines);
            }
            Some(before) if line < 0 => {
                let line = u32::try_from(before + line).unwrap_or(0);
                self.view.scroll_up_to(line, &lines);
                self.meet_the_edge_once_laid_out(area, Meets::Padded);
            }
            Some(_) => go_to(&adjustment, flipped, offset + first.start),
            // Only headings on screen, all alike.
            None => {
                #[expect(clippy::cast_precision_loss, reason = "`line` is a few lines")]
                let above = line as f64 * (first.end - first.start);
                go_to(&adjustment, flipped, offset + first.start + above);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines of `height`, the first starting at `start`.
    fn even(start: f64, height: f64, count: u32) -> Vec<(f64, f64)> {
        (0..count)
            .map(|line| start + f64::from(line) * height)
            .map(|top| (top, top + height))
            .collect()
    }

    /// A mouse's whole notches count, also where GDK names no direction for
    /// them, as on X11; a touchpad's fingers, on X11 in parts of a notch and
    /// on Wayland in pixels, never do, and a wheel of fine steps not while it
    /// turns in them.
    ///
    /// parity: VIEW-077
    #[test]
    fn only_whole_notches_of_a_mouse_move_by_rows() {
        use gdk::ScrollDirection::{Down, Smooth, Up};
        use gdk::ScrollUnit::{Surface, Wheel};
        assert_eq!(turn_of((Down, Wheel), 1.0, None), Turn::Notches(1.0));
        assert_eq!(turn_of((Up, Wheel), -2.0, None), Turn::Notches(-2.0));
        assert_eq!(turn_of((Down, Wheel), 0.125, None), Turn::Fine(0.125));
        assert_eq!(turn_of((Down, Wheel), 1.0, Some(40)), Turn::Fine(1.0));
        assert_eq!(turn_of((Down, Wheel), 1.0, Some(2000)), Turn::Notches(1.0));
        // Without a direction.
        assert_eq!(turn_of((Smooth, Wheel), 1.0, None), Turn::Notches(1.0));
        assert_eq!(turn_of((Smooth, Wheel), -1.0, Some(2000)), Turn::Notches(-1.0));
        assert_eq!(turn_of((Smooth, Wheel), 0.2, None), Turn::Fingers);
        assert_eq!(turn_of((Smooth, Wheel), 0.0, None), Turn::Fingers, "sideways");
        assert_eq!(turn_of((Smooth, Wheel), 1.0, Some(40)), Turn::Fingers);
        assert_eq!(turn_of((Smooth, Surface), 1.0, None), Turn::Fingers);
        assert_eq!(turn_of((Smooth, Surface), 30.0, None), Turn::Fingers);
    }

    /// Notches go whole lines from the one at the edge, add up, and from
    /// inside a line end at a line's edge, never further than a notch.
    ///
    /// parity: VIEW-077
    #[test]
    fn notches_end_at_a_lines_edge() {
        let aligned = even(-320.0, 32.0, 60);
        assert_eq!(target(&aligned, 800.0, 1.0, 3), Target::Line(13));
        assert_eq!(target(&aligned, 800.0, -1.0, 3), Target::Line(7));
        assert_eq!(target(&aligned, 800.0, 4.0, 3), Target::Line(22));
        let inside = even(-330.0, 32.0, 60);
        assert_eq!(target(&inside, 800.0, 1.0, 3), Target::Line(13), "86 pixels on");
        assert_eq!(
            target(&inside, 800.0, -1.0, 3),
            Target::Line(7),
            "106 pixels back"
        );
        assert_eq!(
            target(&inside, 100.0, -1.0, 3),
            Target::Line(8),
            "74, not over 100"
        );
        let further_in = even(-345.0, 32.0, 60);
        assert_eq!(
            target(&further_in, 800.0, 1.0, 3),
            Target::Line(14),
            "103 pixels on"
        );
        // A page's padding above its first line, as Home has.
        assert_eq!(target(&even(20.0, 60.0, 9), 300.0, 1.0, 3), Target::Line(3));
    }

    /// A low window never skips a line, and one lower than a line leaves
    /// the wheel to GTK's distance.
    ///
    /// parity: VIEW-077
    #[test]
    fn a_notch_never_skips_a_line_in_a_low_window() {
        let tall = even(0.0, 277.0, 9);
        assert_eq!(target(&tall, 600.0, 1.0, 2), Target::Line(2));
        assert_eq!(target(&tall, 400.0, 1.0, 2), Target::Line(1));
        assert_eq!(target(&tall, 200.0, 1.0, 2), Target::LineTooLong);
        // Up, the next line is as long, half in sight or not at all.
        let inside = even(-270.0, 289.0, 3);
        assert_eq!(target(&inside, 200.0, -1.0, 2), Target::LineTooLong);
        assert_eq!(target(&even(0.0, 289.0, 1), 200.0, -1.0, 2), Target::LineTooLong);
        assert_eq!(target(&inside, 300.0, -1.0, 2), Target::Line(0));
        let down = even(-831.0, 277.0, 9);
        assert_eq!(target(&down, 400.0, -1.0, 2), Target::Line(2));
        // Only the rows on screen are known.
        let shown = even(0.0, 277.0, 2);
        assert_eq!(target(&shown, 400.0, -1.0, 2), Target::Line(-1));
        assert_eq!(target(&shown, 560.0, 1.0, 2), Target::Line(2));
        assert_eq!(target(&shown, 560.0, -1.0, 2), Target::Line(-2));
    }

    /// List starts at the right edge in a language written that way.
    #[gtk::test]
    fn columns_are_measured_from_the_edge_the_view_starts_at() {
        let bounds = graphene::Rect::new(700.0, 0.0, 198.0, 500.0);
        let margin = gtk::Border::builder().right(2).build();
        assert_eq!(extent(&bounds, margin, true, false, 1000.0), (700.0, 900.0));
        assert_eq!(extent(&bounds, margin, true, true, 1000.0), (100.0, 300.0));
    }
}
