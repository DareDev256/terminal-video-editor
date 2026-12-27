//! A 3D model in the pane, with Blender's habits: drag orbits, wheel zooms, 1 3 7 look straight on.
use super::*;
use crate::model3d::{self, Mesh, Shading, View as Camera};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

/// One arrow press turns 15 degrees, as on Blender's number pad (0.4 degrees per dragged pixel).
const STEP: f32 = 37.5;

pub struct ModelView {
    pub path: PathBuf,
    pub mesh: Option<Mesh>,
    /// Reading a file or rendering a still can wait on Blender, so both run off the screen thread.
    pub loading: Option<Receiver<Result<Mesh, String>>>,
    pub rendering: Option<Receiver<Result<PathBuf, String>>>,
    pub cam: Camera,
    pub spin: bool,
    pub back: super::View,
    pub shot: Option<PathBuf>,
    pub at: Option<(u16, u16)>,
}

impl App {
    pub(super) fn open_model(&mut self, path: &Path) {
        let back = match (&self.model, self.view) {
            (Some(m), _) => m.back,
            (None, v) => v,
        };
        let (tx, rx) = channel();
        let file = path.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(model3d::load(&file).map_err(|e| format!("{e:#}")));
        });
        self.model = Some(ModelView { path: path.to_path_buf(), mesh: None, loading: Some(rx), rendering: None, cam: Camera::default(), spin: true, back, shot: None, at: None });
        self.view = super::View::Model;
        self.player = None;
        self.msg.0.clear();
    }

    /// Picks up what the loader or Blender finished. True when the screen changed.
    pub(super) fn poll_model(&mut self) -> bool {
        let Some(m) = &mut self.model else { return false };
        let mut changed = false;
        if let Some(rx) = &m.loading {
            match rx.try_recv() {
                Ok(Ok(mesh)) => (m.mesh, m.loading, changed) = (Some(mesh), None, true),
                Ok(Err(e)) => {
                    self.leave_model();
                    self.fail(format!("Cannot show the model: {e}"));
                    return true;
                }
                Err(TryRecvError::Disconnected) => {
                    self.leave_model();
                    self.fail("The model reader stopped".to_string());
                    return true;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        let Some(m) = &mut self.model else { return changed };
        if let Some(rx) = &m.rendering {
            match rx.try_recv() {
                Ok(Ok(shot)) => {
                    (m.shot, m.rendering) = (Some(shot), None);
                    self.say("Still rendered: enter lands it in the library");
                    changed = true;
                }
                Ok(Err(e)) => {
                    m.rendering = None;
                    self.fail(e);
                    changed = true;
                }
                Err(TryRecvError::Disconnected) => (m.rendering, changed) = (None, true),
                Err(TryRecvError::Empty) => {}
            }
        }
        changed
    }

    fn leave_model(&mut self) {
        let Some(m) = self.model.take() else { return };
        self.view = m.back;
        if self.view == super::View::Gallery && self.p.is_none() && self.cards.is_empty() {
            self.load_gallery();
        }
    }

    pub(super) fn key_model(&mut self, k: KeyEvent) {
        if matches!(k.code, KeyCode::Esc | KeyCode::Char('q')) {
            return self.leave_model();
        }
        let Some(m) = &mut self.model else { return };
        if m.mesh.is_none() {
            return;
        }
        m.shot = None;
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        match k.code {
            KeyCode::Left if shift => m.cam.pan(-25.0, 0.0, 500.0),
            KeyCode::Right if shift => m.cam.pan(25.0, 0.0, 500.0),
            KeyCode::Up if shift => m.cam.pan(0.0, -25.0, 500.0),
            KeyCode::Down if shift => m.cam.pan(0.0, 25.0, 500.0),
            KeyCode::Left => m.cam.orbit(-STEP, 0.0),
            KeyCode::Right => m.cam.orbit(STEP, 0.0),
            KeyCode::Up => m.cam.orbit(0.0, -STEP),
            KeyCode::Down => m.cam.orbit(0.0, STEP),
            KeyCode::Char('+') | KeyCode::Char('=') => m.cam.zoom_at(1.0, (0.0, 0.0)),
            KeyCode::Char('-') => m.cam.zoom_at(-1.0, (0.0, 0.0)),
            KeyCode::Char('1') => m.cam.front(),
            KeyCode::Char('3') => m.cam.side(),
            KeyCode::Char('7') => m.cam.top(),
            KeyCode::Char('0') => m.cam = Camera::default(),
            KeyCode::Char('z') => {
                m.cam.shading = match m.cam.shading {
                    Shading::Solid => Shading::Wire,
                    Shading::Wire => Shading::Normals,
                    Shading::Normals => Shading::Solid,
                }
            }
            KeyCode::Char(' ') => {
                m.spin = !m.spin;
                return;
            }
            KeyCode::Char('r') => {
                if m.rendering.is_some() {
                    return;
                }
                let (path, cam) = (m.path.clone(), m.cam);
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let _ = tx.send(model3d::beauty(&path, &cam, 1080, 1080).map_err(|e| format!("{e:#}")));
                });
                (m.rendering, m.spin) = (Some(rx), false);
                return self.say("Rendering a still in Blender");
            }
            _ => {}
        }
        m.spin = false;
    }

    /// Enter lands the rendered still in the open project.
    pub(super) fn keep_shot(&mut self) -> bool {
        let Some(shot) = self.model.as_ref().and_then(|m| m.shot.clone()) else { return false };
        if self.p.is_none() {
            self.say("Open a project to keep stills");
            return true;
        }
        self.view = super::View::Cut;
        self.model = None;
        self.bring(&shot, crate::add::Land::Library);
        true
    }

    pub(super) fn mouse_model(&mut self, e: MouseEvent) {
        let (cw, ch, rows, cols) = (self.g.cw as f32, self.g.ch as f32, self.g.rows as f32, self.g.cols as f32);
        let Some(m) = &mut self.model else { return };
        if m.mesh.is_none() {
            return;
        }
        let height = (rows - 6.0).max(1.0) * ch;
        // The pointer from the middle of the picture, in picture heights.
        let at = ((e.column as f32 - cols / 2.0) * cw / height, (e.row as f32 - 2.0 - (rows - 6.0) / 2.0) * ch / height);
        match e.kind {
            MouseEventKind::Down(_) => {
                m.at = Some((e.column, e.row));
                m.spin = false;
            }
            MouseEventKind::Drag(b) => {
                if let Some((x, y)) = m.at {
                    let (dx, dy) = ((e.column as f32 - x as f32) * cw, (e.row as f32 - y as f32) * ch);
                    if b == MouseButton::Left && !e.modifiers.contains(KeyModifiers::SHIFT) {
                        m.cam.orbit(dx, dy);
                    } else {
                        m.cam.pan(dx, dy, height);
                    }
                    m.at = Some((e.column, e.row));
                    m.shot = None;
                }
            }
            MouseEventKind::ScrollUp => (m.shot, _) = (None, m.cam.zoom_at(1.0, at)),
            MouseEventKind::ScrollDown => (m.shot, _) = (None, m.cam.zoom_at(-1.0, at)),
            _ => {}
        }
    }

    pub(super) fn text_model(&self, c: &mut Canvas) {
        let Some(m) = &self.model else { return };
        c.text(1, 0, c.w - 2, &m.path.file_name().unwrap_or_default().to_string_lossy(), S::Bold);
        match &m.mesh {
            Some(mesh) => {
                c.text(1, c.h - 3, c.w - 2, &mesh.info(), S::Dim);
            }
            None => {
                c.text(1, c.h / 2, c.w - 2, "Reading the model. Some files are converted by Blender first, which can wait its turn.", S::Dim);
            }
        }
        c.text(1, c.h - 1, c.w - 2, "drag orbit · shift drag pan · wheel zoom · 1 3 7 views · z shading · space turntable · r Blender still · esc back", S::Dim);
    }

    pub(super) fn draw_model(&mut self, live: &mut Vec<u32>) -> Result<()> {
        let g = self.g;
        let area = Rect { x: 1, y: 2, w: g.cols.saturating_sub(2), h: g.rows.saturating_sub(6) };
        let Some(m) = &self.model else { return Ok(()) };
        let Some(mesh) = &m.mesh else { return Ok(()) };
        let cap = if self.pics.small { 480.0 } else { 960.0 };
        let (w, h) = (area.w as f64 * g.cw as f64, area.h as f64 * g.ch as f64);
        let s = (cap / w).min(1.0);
        let (w, h) = (((w * s) as u32 / 2 * 2).max(2), ((h * s) as u32 / 2 * 2).max(2));
        live.push(SLOT_MAIN);
        match &m.shot {
            Some(shot) => {
                let (shot, side) = (shot.clone(), w.min(h));
                let at = fit(g, area, side, side);
                self.pics.show(&mut self.out, SLOT_MAIN, &format!("{shot:?}"), at, 0, || media::frame(&shot, 0, side, side).ok())?;
            }
            None => {
                let key = format!("m{:?}{w}x{h}{}", m.cam, m.path.display());
                let img = mesh.render(&m.cam, w, h);
                self.pics.show(&mut self.out, SLOT_MAIN, &key, area, 0, || Some(img))?;
            }
        }
        Ok(())
    }
}
