//! Windows shared by Seventy3 and Seventy3 Lite: the look, the recording
//! library, the NR profile manager, the Audio Lab and the tuning wizard.

pub mod lab;
pub mod library;
pub mod profiles;
pub mod theme;
pub mod tune;
pub mod voice;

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
    if !*open {
        return None;
    }
    let mut closed = false;
    let builder =
        egui::ViewportBuilder::default().with_title(title).with_inner_size(size).with_min_inner_size([640.0, 360.0]);
    let out = ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(id), builder, |ui, class| {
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
    }
    out
}
