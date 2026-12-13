//! Windows shared by Seventy3 and Seventy3 Lite: the look, the recording
//! library, the NR profile manager, the Audio Lab and the tuning wizard.

pub mod lab;
pub mod library;
pub mod profiles;
pub mod theme;
pub mod tune;
pub mod voice;

/// What a window's title bar, borders and the taskbar take from the
/// monitor, in points, over and above the window's inside. Generous on
/// purpose: Windows doesn't tell egui where the taskbar is.
const SCREEN_RESERVE: egui::Vec2 = egui::vec2(16.0, 96.0);

/// The largest inside size an OS window can have and still show whole on
/// the monitor the main window is on, or None before the monitor is known.
/// A 13-inch laptop at 150% scaling has about 1280x630 points to offer.
pub fn screen_room(ctx: &egui::Context) -> Option<egui::Vec2> {
    let monitor = ctx.input(|i| i.viewport().monitor_size)?;
    (monitor.x > 0.0 && monitor.y > 0.0).then(|| (monitor - SCREEN_RESERVE).max(egui::vec2(320.0, 240.0)))
}

/// `size` made small enough to fit the screen.
pub fn fit_to_screen(ctx: &egui::Context, size: egui::Vec2) -> egui::Vec2 {
    screen_room(ctx).map_or(size, |room| size.min(room))
}

/// Call once a frame from the main window. The first time the monitor is
/// known, a window that came up larger than the screen (a default sized
/// for a desktop monitor) is shrunk to fit and maximized, so nothing hangs
/// off the bottom of a laptop screen. `done` remembers that it's checked.
pub fn fit_main_window(ctx: &egui::Context, done: &mut bool) {
    if *done {
        return;
    }
    let Some(room) = screen_room(ctx) else { return };
    let Some(inner) = ctx.input(|i| i.viewport().inner_rect) else { return };
    *done = true;
    let size = inner.size();
    if size.x > room.x + 0.5 || size.y > room.y + 0.5 {
        log::info!("Window {size:?} is larger than the screen ({room:?} usable); fitting it");
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size.min(room)));
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
    }
}

/// The tallest a window inside the main window can be, so that it fits
/// between the top and bottom of the main window.
pub fn window_max_height(ctx: &egui::Context) -> f32 {
    (ctx.content_rect().height() - 24.0).max(200.0)
}

/// Shows `contents` in a window of its own (a separate OS window where the
/// platform allows, otherwise a window inside the main one). Sets `open` to
/// false when the user closes it. Returns what `contents` returned.
pub fn os_window<T>(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    size: [f32; 2],
    open: &mut bool,
    mut contents: impl FnMut(&mut egui::Ui) -> T,
) -> Option<T> {
    let viewport_id = egui::ViewportId::from_hash_of(id);
    let memo = egui::Id::unique(("os_window", id));
    if !*open {
        ctx.data_mut(|d| d.remove::<Placement>(memo));
        return None;
    }
    // Where and how big, worked out once when it opens: changing these
    // later would move the window back after the user has moved it.
    let place = match ctx.data(|d| d.get_temp::<Placement>(memo)) {
        Some(p) => p,
        None => {
            let p = placement(ctx, size.into());
            ctx.data_mut(|d| d.insert_temp(memo, p));
            p
        }
    };
    // Kept above the main window while either has the focus, the way an
    // owned dialog is, so the main window can't cover it; and back to an
    // ordinary window when you switch to another program.
    let ours_focused = ctx.input(|i| i.viewport().focused.unwrap_or(false))
        || ctx.input_for(viewport_id, |i| i.viewport().focused.unwrap_or(false));
    let level = if ours_focused { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
    let mut closed = false;
    let mut builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(place.size)
        .with_min_inner_size(egui::vec2(640.0, 360.0).min(place.size))
        .with_window_level(level);
    if let Some(pos) = place.pos {
        builder = builder.with_position(pos);
    }
    let out = ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
        if class != egui::ViewportClass::EmbeddedWindow && ui.ctx().input(|i| i.viewport().close_requested()) {
            closed = true;
        }
        let mut out = None;
        egui::CentralPanel::default().show(ui, |ui| {
            out = Some(contents(ui));
        });
        out
    });
    if closed {
        *open = false;
        ctx.data_mut(|d| d.remove::<Placement>(memo));
    }
    out
}

/// An OS window's first size and position.
#[derive(Clone, Copy)]
struct Placement {
    size: egui::Vec2,
    pos: Option<egui::Pos2>,
}

/// Opens a window just below the top-left of the main window, no larger
/// than the screen and moved up if its bottom would be off screen, so the
/// whole of it shows on a laptop.
fn placement(ctx: &egui::Context, wanted: egui::Vec2) -> Placement {
    // Never larger than the screen: on a laptop, the Audio Lab's default
    // would otherwise open with its bottom (and its buttons) off screen.
    let size = fit_to_screen(ctx, wanted);
    let (outer, monitor) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().monitor_size));
    let pos = outer.map(|outer| {
        let mut pos = outer.min + egui::vec2(40.0, 40.0);
        // Only when the main window is on a monitor whose top-left is at
        // 0,0 (the main one) do we know where that monitor's bottom is.
        if let Some(m) = monitor
            && outer.min.x >= 0.0
            && outer.min.y >= 0.0
            && outer.min.x < m.x
            && outer.min.y < m.y
        {
            let room = m - SCREEN_RESERVE;
            pos.x = pos.x.min(room.x + 8.0 - size.x).max(0.0);
            pos.y = pos.y.min(room.y + 8.0 - size.y).max(0.0);
        }
        pos
    });
    Placement { size, pos }
}
