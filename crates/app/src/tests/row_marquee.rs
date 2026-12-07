//! Where a press and drag on a row starts decides what it does, as in File Explorer (#917, #871):
//! on the item's icon or on the text of one of its cells it drags the item; on the row's blank
//! space (after a short name, the empty part of the right-aligned Size cell) it draws a marquee.

use super::*;
use crate::prefs::Col;
use gpui::{Bounds, Modifiers, MouseButton, Pixels, Point, point, px};

const NAMES: [&str; 5] = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"];

/// A wide window on a folder of five short-named files with a date, in Details.
fn open_rows(cx: &mut TestAppContext) -> (Entity<Explorer>, &mut VisualTestContext) {
    let fs = FakeFs::new();
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    fs.insert_dir(
        r"C:\r",
        NAMES
            .iter()
            .map(|n| Entry::new(*n, EntryKind::File, 1, Some(modified), 0))
            .collect(),
    );
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::default(), r"C:\r");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\r"));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    cx.run_until_parked();
    (view, cx)
}

fn drawn(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} not drawn"))
}

/// The middle of list row `row` (counted from 0) at `x`.
fn on_row(
    view: &Entity<Explorer>,
    cx: &mut VisualTestContext,
    x: Pixels,
    row: f32,
) -> Point<Pixels> {
    let (list, height) = view.update(cx, |v, _| (v.list_bounds_for_test(), v.row_height()));
    point(x, list.top() + height * (row + 0.5))
}

/// Where `col` starts, in window coordinates, and how wide it is.
fn column(view: &Entity<Explorer>, cx: &mut VisualTestContext, col: Col) -> (Pixels, Pixels) {
    view.update(cx, |v, _| v.header_columns_for_test())
        .into_iter()
        .find(|(c, _, _)| *c == col)
        .map_or_else(
            || panic!("{col:?} should be shown"),
            |(_, left, width)| (left, width),
        )
}

/// Presses at `from` and moves two rows down with the button held (not released).
fn press_and_move(view: &Entity<Explorer>, cx: &mut VisualTestContext, from: Point<Pixels>) {
    let row = view.update(cx, |v, _| v.row_height());
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        from + point(px(6.), px(4.)),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    cx.simulate_mouse_move(
        from + point(px(6.), row * 2.),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    cx.run_until_parked();
}

fn release(view: &Entity<Explorer>, cx: &mut VisualTestContext, from: Point<Pixels>) {
    let row = view.update(cx, |v, _| v.row_height());
    cx.simulate_mouse_up(
        from + point(px(6.), row * 2.),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
}

/// A press and drag from `from` drags the item: no marquee.
fn assert_drags(
    view: &Entity<Explorer>,
    cx: &mut VisualTestContext,
    from: Point<Pixels>,
    what: &str,
) {
    press_and_move(view, cx, from);
    assert!(
        cx.update(|_, cx| cx.has_active_drag()),
        "a drag from {what} drags the item"
    );
    assert!(
        !view.update(cx, |v, _| v.marquee_started_for_test()),
        "and draws no marquee from {what}"
    );
    release(view, cx, from);
}

/// A press and drag from `from` (on row 0) draws a marquee over rows 0 to 2: no file drag.
fn assert_marquee(
    view: &Entity<Explorer>,
    cx: &mut VisualTestContext,
    from: Point<Pixels>,
    what: &str,
) {
    press_and_move(view, cx, from);
    assert!(
        !cx.update(|_, cx| cx.has_active_drag()),
        "a drag from {what} drags no file"
    );
    assert_eq!(
        view.update(cx, |v, _| selected_names(v)),
        ["a.txt", "b.txt", "c.txt"],
        "a drag from {what} selects the rows its box reaches"
    );
    release(view, cx, from);
    assert_eq!(
        view.update(cx, |v, _| selected_names(v)).len(),
        3,
        "letting go keeps the box's selection"
    );
}

#[gpui::test]
fn a_drag_from_the_name_text_drags_the_item(cx: &mut TestAppContext) {
    let (view, cx) = open_rows(cx);
    let from = drawn(cx, "name:b.txt").center();
    assert_drags(&view, cx, from, "the name");
}

#[gpui::test]
fn a_drag_from_the_blank_after_a_short_name_draws_a_marquee(cx: &mut TestAppContext) {
    let (view, cx) = open_rows(cx);
    let name = drawn(cx, "name:a.txt");
    let (left, width) = column(&view, cx, Col::Name);
    let x = name.right() + px(40.);
    assert!(x < left + width, "still in the Name column");
    let from = point(x, name.center().y);
    assert_marquee(&view, cx, from, "the blank after the name");
}

#[gpui::test]
fn a_drag_from_the_date_text_drags_the_item(cx: &mut TestAppContext) {
    let (view, cx) = open_rows(cx);
    let (left, _) = column(&view, cx, Col::Modified);
    let from = on_row(&view, cx, left + px(6.), 1.);
    assert_drags(&view, cx, from, "the date");
}

#[gpui::test]
fn a_drag_from_the_empty_left_of_the_size_draws_a_marquee(cx: &mut TestAppContext) {
    let (view, cx) = open_rows(cx);
    let (left, _) = column(&view, cx, Col::Size);
    let from = on_row(&view, cx, left + px(3.), 0.);
    assert_marquee(&view, cx, from, "the empty left part of the Size cell");
}

#[gpui::test]
fn a_drag_from_the_icon_drags_the_item(cx: &mut TestAppContext) {
    let (view, cx) = open_rows(cx);
    let (left, _) = column(&view, cx, Col::Name);
    let from = on_row(&view, cx, left + crate::theme::icon() / 2., 1.);
    assert_drags(&view, cx, from, "the icon");
}

/// The column view's current column: beside a short name the row is blank too.
#[gpui::test]
fn the_column_view_draws_a_marquee_from_beside_a_name(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\m", vec![dir("one")]);
    fs.insert_dir(r"C:\m\one", NAMES.iter().map(|n| file(n, 1)).collect());
    let (ws, cx) = setup_workspace_with(cx, fs, Arc::default(), r"C:\m\one");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\m\one"));
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    cx.dispatch_action(crate::explorer::ViewColumns);
    wait_until(cx, &view, "the column view", Explorer::columns_active);
    cx.run_until_parked();
    let name = drawn(cx, "name:a.txt");
    assert_marquee(
        &view,
        cx,
        point(name.right() + px(30.), name.center().y),
        "beside the name",
    );
    let name = drawn(cx, "name:b.txt");
    assert_drags(&view, cx, name.center(), "the name");
}
