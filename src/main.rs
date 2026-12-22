#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod pak;
mod skins;

use eframe::egui;
use skins::{Pack, State};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

const TITLE: &str = "ASTRO ALL CUSTOM SKINS";

/// packs\, backups\ and the remembered game folder live next to the exe.
fn home() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default()
}

fn main() -> eframe::Result {
    // `--status <CUSA folder>`: print every pack's state without writing anything
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() == 3 && args[1] == "--status" {
        match status(PathBuf::from(&args[2])) {
            Ok(rows) => rows.iter().for_each(|(p, s)| println!("{}: {s:?}", p.name)),
            Err(e) => println!("error: {e}"),
        }
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([760.0, 720.0]).with_min_inner_size([420.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native(TITLE, options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))))
}

type Rows = Vec<(Pack, Result<State, String>)>;

fn status(game: PathBuf) -> Result<Rows, String> {
    let arc = skins::archives(&game)?;
    let packs = skins::load_packs(&home().join("packs"))?;
    Ok(packs.into_iter().map(|p| (p.clone(), skins::state(&p, &arc))).collect())
}

/// message to show, then the refreshed cards
type Done = (String, Result<Rows, String>);

struct App {
    game: Option<PathBuf>,
    rows: Rows,
    message: String,
    busy: Option<Receiver<Done>>,
    /// by pack id; None = no readable image.png
    pictures: HashMap<String, Option<egui::TextureHandle>>,
}

/// The pack's optional image.png.
fn picture(ctx: &egui::Context, pack: &Pack) -> Option<egui::TextureHandle> {
    let mut r = image::ImageReader::open(Path::new(&pack.dir).join("image.png")).ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    r.limits(limits);
    let img = r.decode().ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let img = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture(&pack.id, img, egui::TextureOptions::LINEAR))
}

impl App {
    fn new(ctx: &egui::Context) -> App {
        let game = std::fs::read_to_string(home().join("game.txt")).ok().map(|s| PathBuf::from(s.trim()));
        let mut app = App { game, rows: Vec::new(), message: String::new(), busy: None, pictures: HashMap::new() };
        app.start(ctx, None);
        app
    }

    /// Run the action (if any) and re-read every card, off the UI thread.
    fn start(&mut self, ctx: &egui::Context, action: Option<(Pack, bool)>) {
        let Some(game) = self.game.clone() else { return };
        let (tx, rx) = channel();
        self.busy = Some(rx);
        self.message = "Working…".into();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let msg = action.map_or(Ok(String::new()), |(pack, install)| {
                let arc = skins::archives(&game)?;
                skins::apply(&pack, &arc, &home().join("backups"), install, &skins::game_running)
                    .map(|m| format!("{}: {m}", pack.name))
            });
            // undo a write that was cut off (power loss, crash) before reading the cards
            let undone = match skins::archives(&game) {
                Ok(arc) if !skins::game_running() => skins::recover(&arc),
                _ => Ok(()),
            };
            let msg = msg.and_then(|m| undone.map(|()| m));
            let _ = tx.send((msg.unwrap_or_else(|e| e), status(game)));
            ctx.request_repaint();
        });
    }

    fn choose(&mut self, ctx: &egui::Context) {
        let Some(dir) = rfd::FileDialog::new().set_title("Game CUSA folder").pick_folder() else { return };
        match skins::archives(&dir) {
            Ok(_) => {
                let _ = std::fs::write(home().join("game.txt"), dir.to_string_lossy().as_bytes());
                self.game = Some(dir);
                self.rows.clear();
                self.pictures.clear();
                self.start(ctx, None);
            }
            Err(e) => self.message = e,
        }
    }
}

impl eframe::App for App {
    // a write must not be cut off by closing the window
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.busy.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if let Some((msg, rows)) = self.busy.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.busy = None;
            self.message = msg;
            match rows {
                Ok(r) => {
                    for (pack, _) in &r {
                        self.pictures.entry(pack.id.clone()).or_insert_with(|| picture(ctx, pack));
                    }
                    self.rows = r;
                }
                Err(e) => self.message = e,
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let idle = self.busy.is_none();
        egui::Panel::top("game").show(ui, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(idle, egui::Button::new("Choose CUSA folder…")).clicked() {
                    self.choose(&ctx);
                }
                let path = self.game.as_ref().map_or("no folder chosen".into(), |g| g.display().to_string());
                ui.add(egui::Label::new(path).truncate());
            });
            ui.add_space(8.0);
        });
        egui::Panel::bottom("message").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if !idle {
                    ui.spinner();
                }
                ui.label(&self.message);
            });
            ui.add_space(6.0);
        });
        let mut action = None;
        egui::CentralPanel::default().show(ui, |ui| {
            if self.game.is_some() && idle && self.rows.is_empty() {
                ui.label("No mod packs found in the \"packs\" folder next to the app.");
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (pack, state) in &self.rows {
                        let picture = self.pictures.get(&pack.id).and_then(Option::as_ref);
                        if let Some(install) = card(ui, pack, state, picture, idle) {
                            action = Some((pack.clone(), install));
                        }
                    }
                });
            });
        });
        if action.is_some() {
            self.start(&ctx, action);
        }
    }
}

const CARD: egui::Vec2 = egui::vec2(164.0, 262.0);
const PICTURE: f32 = 128.0;

/// One skin: picture on top. Returns Some(true) for INJECT, Some(false) for RESTORE.
fn card(ui: &mut egui::Ui, pack: &Pack, state: &Result<State, String>, picture: Option<&egui::TextureHandle>, idle: bool) -> Option<bool> {
    let mut action = None;
    ui.allocate_ui(CARD, |ui| {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_min_size(CARD - egui::vec2(14.0, 14.0));
            ui.set_max_width(CARD.x - 14.0);
            ui.vertical_centered(|ui| {
                match picture {
                    Some(t) => {
                        ui.add(egui::Image::new(t).fit_to_exact_size(egui::Vec2::splat(PICTURE))).on_hover_text(&pack.name);
                    }
                    None => {
                        let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(PICTURE), egui::Sense::hover());
                        let letter = pack.name.chars().next().unwrap_or('?');
                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, letter, egui::FontId::proportional(64.0), ui.visuals().weak_text_color());
                    }
                }
                ui.add(egui::Label::new(egui::RichText::new(&pack.name).strong().size(15.0)).truncate());
                ui.add(egui::Label::new(egui::RichText::new(format!("replaces {}", pack.replaces)).small()).truncate());
                match state {
                    Ok(State::Installed) => ui.colored_label(egui::Color32::LIGHT_GREEN, "installed"),
                    Ok(State::Original) => ui.label("original"),
                    Ok(State::Partial) => ui.colored_label(egui::Color32::YELLOW, "partly installed"),
                    Ok(State::Conflict) => ui.colored_label(egui::Color32::LIGHT_RED, "changed by another mod"),
                    Err(e) => ui.add(egui::Label::new(egui::RichText::new(e).color(egui::Color32::LIGHT_RED)).truncate()),
                };
                let s = state.as_ref().ok();
                let can = |not: State| idle && s.is_some_and(|&s| s != not && s != State::Conflict);
                let size = egui::vec2(PICTURE, 22.0);
                if ui.add_enabled(can(State::Installed), egui::Button::new("INJECT").min_size(size)).clicked() {
                    action = Some(true);
                }
                if ui.add_enabled(can(State::Original), egui::Button::new("RESTORE").min_size(size)).clicked() {
                    action = Some(false);
                }
            });
        });
    });
    action
}
