//! The editor. It opens only when asked and holds no state the project does not.
use crate::canvas::{self, Canvas, S};
use crate::gfx::{fit, geometry, Geometry, Rect, Screen};
use crate::model::Timeline;
use crate::paint::{Depth, Look};
use crate::play::{Player, Step};
use crate::store::{registered, Project};
use crate::{engine, export, media, ops, proxy};
use std::collections::HashMap;
use std::path::Path;

mod activity;
mod extra;
mod film;
mod find;
mod forming;
mod frames;
mod hear;
mod libplay;
mod inspect;
use inspect::Tool;
mod keys;
mod learned;
mod live;
mod motion;
mod onair;
mod model_view;
mod modes;
mod pick;
mod pipeline;
mod screens;
pub(crate) use screens::changes;
mod strip;
mod trim;
mod transport;
mod words;
pub use strip::PEAK_RATE;
pub(crate) use strip::shorten;
use extra::DropTo;
use crate::add::Land;
use anyhow::{anyhow, Result};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use crossterm::{execute, terminal};
use std::io::{Stdout, Write};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const SLOT_MAIN: u32 = 1;
const SLOT_B: u32 = 2;
const SLOT_FLY: u32 = 3; // 3, 4, 5
const SLOT_GRID: u32 = 10;
const SLOT_STRIP: u32 = 100;
const SLOT_LIB: u32 = 300;
const SLOT_WAVE: u32 = 400; // one per audio lane
const SLOT_HEAD: u32 = 420;
const SLOT_DROP: u32 = 421;
const SLOT_PIPE: u32 = 500;
const SLOT_GHOST: u32 = 430; // the clip in your hand
const SLOT_JOB: u32 = 431;
const SLOT_FORM: u32 = 432; // shots being made, up to three
const SLOT_MOVE: u32 = 440; // clips the agent is throwing in or out
const SLOT_WORDS: u32 = 450; // texts over the picture

#[derive(Clone, Copy, PartialEq)]
enum View {
    Gallery,
    Cut,
    Compare,
    Board,
    Export,
    Pipeline,
    Model,
    Activity,
}

#[derive(Clone, Copy, PartialEq)]
enum Release {
    Auto,
    Hold,
    Now,
    Live,
}

enum Input {
    Note { start: i64, end: Option<i64>, text: String, keep: bool },
    Card { kind: &'static str, text: String },
    Words { id: Option<String>, frame: i64, text: String },
    Marker { frame: i64, text: String },
    /// a time to go to
    Goto { text: String },
}

enum Edit {
    /// `left`: the clip before the cut; `clip`: the one under the playhead, for slip and slide
    Trim { left: usize, clip: usize, frames: i64, tool: Tool },
    Inspect(Box<inspect::Inspect>),
    Take { clip: usize, pick: usize },
    /// the inside of a scene of a film made of code
    Scene(Box<film::Panel>),
}

struct Fly {
    clips: Vec<String>,
    start: Instant,
    /// A newcomer appears large before it travels.
    pop: bool,
}

struct Summary {
    dir: PathBuf,
    name: String,
    /// what went wrong, for a project that cannot be read
    line: String,
    ready: usize,
    thumb: Option<(Project, Timeline)>,
    len: String,
    clips: usize,
    notes: usize,
    edited: Option<u64>,
}

/// A run of backward play.
struct BackRun {
    /// the clock: at `since` the playhead stood at `from`
    since: Instant,
    from: i64,
    /// when the last step was taken
    last: Instant,
    /// the cut and size the pictures belong to
    serial: u64,
    reel: engine::Back,
    /// the reader has given its first picture
    seen: bool,
}

struct App {
    out: Stdout,
    pics: Screen,
    g: Geometry,
    prev: Option<Canvas>,
    view: View,
    cards: Vec<Summary>,
    pick: usize,
    p: Option<Project>,
    t: Option<Timeline>,
    other: Option<Timeline>,
    /// Compare shows both versions (0), only the one before (1) or only the one after (2).
    cmp_view: u8,
    /// A proposal written before the latest edits, and whether replacing them was confirmed.
    stale: (bool, bool),
    frame: i64,
    mark: (Option<i64>, Option<i64>),
    input: Option<Input>,
    edit: Option<Edit>,
    msg: (String, bool, Instant),
    release: Release,
    unsent: Option<u64>,
    deadline: Option<Instant>,
    quiet: Duration,
    player: Option<Player>,
    live: live::Live,
    /// the live session, when this cut has one
    air: onair::OnAir,
    preparing: Option<(Receiver<Result<PathBuf, String>>, i64)>,
    fly: Option<Fly>,
    /// timeline geometry of the last draw: row range, first column, width, first frame, frames shown
    lane: (u16, u16, u16, u16, i64, i64),
    zoom: u32,
    /// The colours, what Settings remembers of them, and how many this terminal has.
    look: Look,
    look_kept: Look,
    /// live sessions neither read nor leave lines about how the person cuts
    taste_off: bool,
    /// those lines, open to be read, and what Settings says of them
    taste: Option<learned::Learned>,
    taste_says: String,
    /// how many a session left behind when it was left, or why none, for the line said after closing
    learned: Result<usize, String>,
    depth: Depth,
    /// which keys: 0.8 or Final Cut
    keys: keys::Layout,
    /// the one-time line about Final Cut's keys has been shown (kept in settings.json)
    keys_told: bool,
    keys_told_put: bool,
    /// ctrl-l: the range goes round and round
    looping: bool,
    /// a number being typed into an open trim, and the frame of the cut it moves
    trim_typed: String,
    trim_at: i64,
    /// the engine holding the library item in front (a second player, dropped when the library closes)
    lib_deck: Option<crate::engine::Deck>,
    lib_still: Option<crate::engine::Shot>,
    /// in and out of each library item, in frames of the item (`<project>/.vs/library.json`)
    lib_marks: libplay::LibMarks,
    /// the library item w e d q use: the one last shown or chosen, so the keys work from the timeline too
    lib_pick: Option<String>,
    /// the library list's order while it is open: sorted when it opens, then kept, so the highlight stays on its item
    lib_order: Vec<String>,
    /// a range is playing once: where the playhead rests when it ends (the out)
    range_out: Option<i64>,
    /// how fast the cut plays now, signed (1.0 is normal, negative is backward)
    speed: f32,
    /// backward play, by the cut's own clock (the system's own reverse draws one picture in five)
    back: Option<BackRun>,
    /// what is wrong with the sound at the cuts, listened to in the background
    hear: hear::Hear,
    /// filmstrip boxes of the main track
    strip: Vec<FilmBox>,
    /// waveform boxes: track index and place
    waves: Vec<(usize, Rect, bool)>,
    /// the sound lane under the main track (key k)
    sound_lane: bool,
    thumbs: strip::Thumbs,
    /// pictures of the pipeline view, laid out with its text
    pipe: Vec<(strip::Want, Rect)>,
    drag: Option<Drag>,
    board_sel: usize,
    /// the board's rows and what they were built from
    board: (String, Vec<screens::Row>),
    export_sel: usize,
    receipt: Option<export::Receipt>,
    exporting: Option<screens::Exporting>,
    export_end: Option<screens::Ended>,
    /// where the chosen target would be written next
    export_dest: Option<PathBuf>,
    /// the minute the board or gallery ages were last drawn in
    screens_clock: u64,
    /// the project whose picture the gallery shows
    hero_of: String,
    pending: Vec<crate::store::Event>,
    /// clips, markers and the playhead pull a drag to them (key N)
    snap: bool,
    /// the settings line last used, and the last settings that could be shown
    last_row: Option<inspect::Row>,
    polled: Instant,
    /// what the 250 ms poll last read, so it can skip reading it again
    seen: extra::Seen,
    drop_to: DropTo,
    /// where clips were, when they started moving, and for how many seconds
    slide: Option<(HashMap<String, (i64, i64)>, Instant, f64)>,
    /// the cut as a drop will leave it, painted while it is being saved
    dropping: Option<Timeline>,
    /// the last filmstrip drawn for each main-track clip, by clip id
    films: HashMap<String, std::sync::Arc<media::Image>>,
    movers: Vec<motion::Mover>,
    motion_on: bool,
    forming: forming::Forming,
    /// the picture fills the pane
    full: bool,
    /// when feedback last went to the agent, for the button to say so
    sent: Option<Instant>,
    /// the event log as last read, newest last
    log: Vec<crate::store::Event>,
    act_sel: usize,
    settings: bool,
    popups: bool,
    flash: Option<Instant>,
    mode_sig: String,
    renders: Vec<(String, u64)>,
    unseen: usize,
    show_renders: bool,
    pop_until: Option<Instant>,
    act_new: HashMap<u64, Instant>,
    act_clock: u64,
    ascii: bool,
    /// where Esc goes from Compare
    back_to: View,
    /// the text row of the timeline: its screen row, and each block's id, first and end column
    word_row: (u16, Vec<(String, u16, u16)>),
    /// texts on the picture: id and place in pixels
    word_boxes: Vec<(String, (f64, f64, f64, f64))>,
    word_sizes: HashMap<String, (u32, u32, u16, u16)>,
    picture_box: Rect,
    picked_text: Option<String>,
    held_text: Option<crate::model::Text>,
    arrived: Option<(String, Instant)>,
    library: bool,
    /// the library item shown in the picture in place of the cut, and whether it has the keys
    lib: Option<libplay::LibView>,
    lib_focus: bool,
    /// ctrl-f: what is typed in the find box, whether the box has the keys, rejects shown, favourites and rejects of each item
    lib_find: String,
    lib_finding: bool,
    lib_rejects_shown: bool,
    lib_flags: find::LibFlags,
    lib_sel: usize,
    lib_top: usize,
    lib_rows: Vec<(String, Rect)>,
    /// where the current run of play began, and the playhead when play last stopped (see transport)
    play_run: Option<(i64, i64)>,
    /// the play, pause and stop buttons of the last draw, for the mouse
    transport: Vec<(Rect, transport::Btn)>,
    /// video and audio lanes of the last draw: track index, first row, rows
    lanes: Vec<(usize, u16, u16)>,
    picked: Option<(String, usize)>,
    jobs: Vec<crate::jobs::Job>,
    said: Vec<(u64, String)>,
    agent_sig: String,
    waiting: Option<Instant>,
    frames: frames::Frames,
    /// a frame that could not be drawn, so it is not asked for again and again
    bad_frame: String,
    /// sources shown from light copies, and what that was worked out from
    light: (proxy::Mode, usize),
    light_sig: String,
    /// Blockout exports on their way in: size last seen, and whether reading it already failed
    incoming: HashMap<PathBuf, (u64, bool)>,
    looked: Instant,
    building: Option<Receiver<Result<(usize, usize), String>>>,
    model: Option<model_view::ModelView>,
    mouse_at: (u16, u16),
    help: bool,
    /// which page of the keys is up
    help_page: usize,
    quit: bool,
    /// a film made of code: what is drawn, saved and changed outside
    code: film::Code,
}

#[derive(Clone, Copy)]
struct FilmBox {
    index: usize,
    area: Rect,
    /// cells of the clip left of the box, and the clip's whole width in cells
    hidden: f64,
    full: f64,
    ends: (bool, bool),
    picked: bool,
}

/// Rows each lane gets, top to bottom: upper video lanes, the main track, then sound.
fn lane_plan(t: &Timeline, h: u16) -> Vec<(usize, u16)> {
    let main = t.tracks.iter().position(|k| k.kind == "video");
    let first_sound = t.tracks.iter().position(|k| k.kind != "video");
    let mut order: Vec<usize> = (0..t.tracks.len()).filter(|i| t.tracks[*i].kind == "video").rev().collect();
    order.extend((0..t.tracks.len()).filter(|i| t.tracks[*i].kind != "video"));
    let (primary, sound) = match h {
        46.. => (7, 3),
        38..=45 => (6, 3),
        30..=37 => (5, 2),
        24..=29 => (3, 1),
        _ => (2, 1),
    };
    order.into_iter().map(|i| (i, if Some(i) == main { primary } else if Some(i) == first_sound { sound } else { 1 })).collect()
}

/// A clip whose sound already has a clip of its own on a sound track needs no second picture.
fn has_own_sound(t: &Timeline, k: &crate::model::Clip) -> bool {
    t.tracks.iter().any(|o| o.kind != "video" && o.clips.iter().any(|x| crate::edit::fits(x, k)))
}

/// Rows of the Audio lane under the main track: the sound that rides inside its clips, or "no audio".
fn sound_rows(t: &Timeline, h: u16, on: bool) -> u16 {
    let any = t.video().is_some_and(|v| v.clips.iter().any(|k| !has_own_sound(t, k)));
    if on && any { if h >= 30 { 2 } else { 1 } } else { 0 }
}

#[derive(Clone, Copy)]
enum Drag {
    Range(i64),
    Roll { from: i64 },
    /// pressed on a main-track clip; it becomes a move once the pointer travels
    Clip { index: usize, col: u16, moving: bool },
    Asset { row: usize, moving: bool },
    Words { grab: words::Grab },
}

/// Look at one model without a project.
#[cfg(test)]
pub fn agent_ago(secs: u64) -> String {
    activity::ago(secs)
}

/// The film-safe switch lives with the canvas, which every line of text goes through.
pub fn canvas_film(on: bool) {
    canvas::set_film(on);
}

pub fn view_model(file: &Path) -> Result<()> {
    crate::engine::beside_main_loop(|| start(None, false, Some(file), String::new()))
}

/// `hello` is said in the message line when the editor is up.
pub fn run(open: Option<Project>, small: bool, hello: String) -> Result<()> {
    crate::engine::beside_main_loop(|| start(open, small, None, hello))
}

fn new_app(small: bool) -> App {
    let quiet = std::env::var("VS_QUIET").ok().and_then(|v| v.parse().ok()).unwrap_or(120);
    App {
        seen: Default::default(), code: Default::default(),
        out: std::io::stdout(), pics: Screen::new(small), g: geometry(), prev: None, view: View::Gallery, cards: vec![], pick: 0,
        p: None, t: None, other: None, cmp_view: 0, stale: (false, false), frame: 0, mark: (None, None), input: None, edit: None,
        msg: (String::new(), false, Instant::now()), release: Release::Auto, unsent: None, deadline: None, quiet: Duration::from_secs(quiet),
        player: None, live: Default::default(), air: Default::default(), preparing: None, fly: None, lane: (0, 0, 0, 0, 0, 1), zoom: 1, keys: keys::Layout::default(), look: Look::default(), look_kept: Look::default(), taste_off: false, taste: None, taste_says: String::new(), learned: Ok(0), depth: Default::default(), keys_told: true, keys_told_put: true, looping: false, trim_typed: String::new(), trim_at: 0, lib_deck: None, lib_still: None, lib_marks: Default::default(), lib_pick: None, lib_order: vec![], range_out: None, speed: 1.0, back: None, hear: Default::default(), strip: vec![], waves: vec![], sound_lane: true, thumbs: strip::Thumbs::new(), pipe: vec![], drag: None, board_sel: 0, board: (String::new(), vec![]), export_sel: 0,
        receipt: None, exporting: None, export_end: None, export_dest: None, screens_clock: 0, hero_of: String::new(), pending: vec![], snap: true, last_row: None, polled: Instant::now(), help: false, help_page: 0, quit: false,
        drop_to: DropTo::Timeline, slide: None, arrived: None, library: false, lib: None, lib_focus: false, lib_find: String::new(), lib_finding: false, lib_rejects_shown: false, lib_flags: Default::default(), lib_sel: 0, lib_top: 0, lib_rows: vec![], play_run: None, transport: vec![], lanes: vec![],
        picked: None, jobs: vec![], said: vec![], agent_sig: String::new(), waiting: None, frames: frames::Frames::new(), bad_frame: String::new(), light: (proxy::Mode::Auto, 0), light_sig: String::new(), incoming: HashMap::new(), looked: Instant::now(), building: None, model: None, mouse_at: (0, 0),
        dropping: None, films: HashMap::new(), movers: vec![], forming: forming::Forming::new(), motion_on: std::env::var("TCPRO_MOTION").map_or(true, |v| v != "0"), full: false,
        sent: None, log: vec![], settings: false, popups: true, flash: None, mode_sig: String::new(), renders: vec![], unseen: 0, show_renders: false, pop_until: None, act_sel: 0, act_new: HashMap::new(), act_clock: 0, ascii: std::env::var_os("TCPRO_ASCII").is_some(), back_to: View::Cut, word_row: (0, vec![]), word_boxes: vec![], word_sizes: HashMap::new(), picture_box: Rect { x: 0, y: 0, w: 1, h: 1 }, picked_text: None, held_text: None,
    }
}

fn start(open: Option<Project>, small: bool, model: Option<&Path>, hello: String) -> Result<()> {
    // SAFETY: isatty on the standard descriptors.
    if unsafe { libc::isatty(0) == 0 || libc::isatty(1) == 0 } {
        return Err(anyhow!("the editor needs a terminal; use status, note, propose or export from scripts"));
    }
    let open_default = open.is_none() && model.is_none();
    let mut a = new_app(small);
    a.start_settings();
    terminal::enable_raw_mode()?;
    execute!(a.out, terminal::EnterAlternateScreen, event::EnableMouseCapture, event::EnableBracketedPaste)?;
    // Ask the terminal whether it shows pictures (capped at 250 ms); the clear below wipes anything it printed instead.
    let notice = a.pics.settle(&mut a.out);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        restore();
        hook(i)
    }));
    // Autowrap off, cursor hidden, clear before any picture is sent.
    write!(a.out, "\x1b[?7l\x1b[?25l\x1b[2J")?;
    let r = (|| {
        match open {
            Some(p) => a.open(p)?,
            None => a.load_gallery(),
        }
        if !hello.is_empty() {
            a.say(hello);
        }
        if open_default && a.p.is_none() {
            // `tcpro` alone opens the newest project on what has been happening in it.
            if let Some(p) = registered().into_iter().find_map(|d| Project::open(d).ok().filter(|p| p.head().is_ok())) {
                a.open(p)?;
                a.view = View::Activity;
            }
        }
        if let Some(f) = model {
            a.open_model(f);
        }
        if let Some(n) = notice {
            a.say(n);
        }
        a.main_loop()
    })();
    let left = a.air_leave().then(|| a.p.as_ref().map(|p| format!("The live session is paused. It goes on from here: {} {:?}", crate::session::command(), p.dir))).flatten();
    let _ = a.pics.clear(&mut a.out);
    a.player = None;
    proxy::stop();
    let owed = a.film_owed();
    a.code = Default::default();
    restore();
    let learned = match &a.learned {
        Ok(0) => None,
        Ok(n) => Some(format!("What it said about how you cut ({n} line{}) goes to your next one: tcpro taste", if *n == 1 { "" } else { "s" })),
        Err(e) => Some(format!("What it said about how you cut was not kept: {e}")),
    };
    for s in owed.into_iter().chain(left).chain(learned) {
        println!("{s}");
    }
    r
}

/// Whether the lines that live sessions leave about how the person cuts are switched off in Settings.
pub(crate) fn taste_off() -> bool {
    modes::load().taste == "off"
}

fn restore() {
    let mut o = std::io::stdout();
    if crate::gfx::on() {
        let _ = write!(o, "\x1b_Ga=d,d=A,q=2\x1b\\");
    }
    let _ = write!(o, "\x1b[?7h\x1b[?25h");
    let _ = execute!(o, event::DisableBracketedPaste, event::DisableMouseCapture, terminal::LeaveAlternateScreen);
    let _ = terminal::disable_raw_mode();
    let _ = o.flush();
}

impl App {
    fn say(&mut self, m: impl Into<String>) {
        self.msg = (m.into(), false, Instant::now());
    }
    fn fail(&mut self, m: impl std::fmt::Display) {
        self.msg = (m.to_string(), true, Instant::now());
    }

    fn load_gallery(&mut self) {
        self.air_leave();
        self.learned_told();
        self.view = View::Gallery;
        self.player = None;
        self.lib_leave();
        self.cards = registered()
            .into_iter()
            .map(|dir| match Project::open(&dir).and_then(|p| Ok((p.head()?, p))) {
                Ok((t, p)) => {
                    let ready = p.pending().len();
                    let notes = t.notes.iter().filter(|n| n.state == "open").count();
                    let secs = t.frames() as f64 / t.fps();
                    let edited = p.events().last().map(|e| e.ts);
                    let clips = t.tracks.iter().map(|k| k.clips.len()).sum();
                    Summary { dir, name: t.name.clone(), line: String::new(), ready, len: format!("{}:{:02}", secs as i64 / 60, secs as i64 % 60), clips, notes, edited, thumb: Some((p, t)) }
                }
                Err(e) => Summary { name: dir.file_name().unwrap_or_default().to_string_lossy().into_owned(), line: if dir.exists() { e.to_string() } else { "Project moved".into() }, ready: 0, thumb: None, len: String::new(), clips: 0, notes: 0, edited: None, dir },
            })
            .collect();
        self.cards.sort_by_key(|c| std::cmp::Reverse(c.ready));
        self.pick = self.pick.min(self.cards.len().saturating_sub(1));
    }

    fn open(&mut self, p: Project) -> Result<()> {
        let t = p.head()?;
        self.air_leave();
        self.learned_told();
        // Edits saved earlier but never released are held until you re-arm them.
        let ev = p.events();
        let sent = ev.iter().rev().find(|e| e.kind == "feedback_ready").map(|e| e.seq).unwrap_or(0);
        self.unsent = ev.iter().find(|e| e.seq > sent && e.actor == "human" && matches!(e.kind.as_str(), "note" | "edit")).map(|e| e.seq - 1);
        self.deadline = None;
        self.pending = p.pending();
        self.lib_reset();
        self.t = Some(t);
        self.p = Some(p);
        self.frame = 0;
        self.mark = (None, None);
        self.slide = None;
        self.movers.clear();
        self.films.clear();
        self.full = false;
        self.sent = None;
        self.picked_text = None;
        self.held_text = None;
        self.picked = None;
        self.agent_sig.clear();
        self.seen = Default::default();
        self.said.clear();
        self.light_sig.clear();
        self.bad_frame.clear();
        self.incoming.clear();
        self.forming.restart(self.p.as_ref());
        self.view = View::Cut;
        self.log.clear();
        self.act_new.clear();
        self.poll_agent();
        self.film_reset();
        self.air_open();
        Ok(())
    }

    fn busy(&self) -> bool {
        self.player.is_some() || self.back.is_some() || self.preparing.is_some() || self.input.is_some() || self.edit.is_some() || self.drag.is_some() || self.model.is_some()
    }

    fn commit(&mut self, kind: &str, change: impl FnOnce(&mut Timeline) -> Result<String>) {
        self.committed(kind, change);
    }

    /// The same, and whether it is in the cut.
    fn committed(&mut self, kind: &str, change: impl FnOnce(&mut Timeline) -> Result<String>) -> bool {
        if self.air.running() {
            // The keys have stopped the agent already; this is for whatever else ends here. What was meant for the cut
            // as it was is not done to another one.
            let was = self.t.as_ref().map(|t| t.revision_id.clone());
            self.air_hold();
            if was != self.t.as_ref().map(|t| t.revision_id.clone()) {
                self.say("Paused. The agent had just made a move, so nothing of yours was done: do it again");
                return false;
            }
        }
        let (Some(p), Some(t)) = (self.p.clone(), self.t.clone()) else { return false };
        match p.commit(Some(&t.revision_id), kind, "human", change) {
            Ok(n) => {
                let seq = p.events().last().map(|e| e.seq).unwrap_or(1);
                let what = p.events().last().map(|e| e.detail.clone()).unwrap_or_default();
                self.set_cut(n);
                self.air_stay();
                self.say(what);
                if kind != "board" {
                    self.instant_check(&t);
                    self.arm(seq - 1);
                }
                true
            }
            Err(e) => {
                self.fail(&e);
                if let Ok(h) = p.head() {
                    self.set_cut(h);
                }
                false
            }
        }
    }

    fn send(&mut self) {
        let (Some(p), Some(first)) = (&self.p, self.unsent) else { return self.say("Nothing new to send") };
        match p.head_id().and_then(|h| p.log("feedback_ready", &h, "human", &first.to_string())) {
            Ok(_) => {
                self.unsent = None;
                self.deadline = None;
                self.sent = Some(Instant::now());
                self.say("Feedback released to your agent");
            }
            Err(e) => self.fail(e),
        }
    }

    fn undo_last(&mut self) {
        self.step_back(false);
    }

    /// Undo, or redo: the whole cut as it was one change ago. A version that cannot be read any more is
    /// stepped over, so one bad file never ends undo.
    fn step_back(&mut self, redo: bool) {
        let Some(p) = self.p.clone() else { return };
        let (undo, again) = p.steps();
        let list = if redo { again } else { undo };
        // Redo replays one change only: a later one would not be what was undone last.
        let old = list.iter().rev().take(if redo { 1 } else { usize::MAX }).find_map(|(r, what)| Some((p.load(r).ok()?, what.clone())));
        let Some((old, what)) = old else { return self.say(if redo { "Nothing to redo" } else { "Nothing to undo" }) };
        let what = crate::reject::plain(&what);
        self.edit = None;
        // The picked clip is known by its place, and that may be another clip now.
        self.picked = None;
        let before = self.t.clone();
        self.commit("edit", move |t| {
            let id = old.revision_id.clone();
            t.become_again(old);
            Ok(if redo { format!("redid {id}") } else { format!("undid back to {id}") })
        });
        // Say what it was in words, not by number.
        if let (Some(b), Some(now)) = (before, &self.t) {
            if b.revision_id != now.revision_id {
                self.say(if redo { format!("Brought back: {what}") } else { format!("Undid: {what} · Y brings it back") });
            }
        }
    }

    /// The cut as it would be if the tentative gesture were kept.
    fn shown(&self) -> Option<Timeline> {
        if let Some(t) = &self.dropping {
            return Some(t.clone());
        }
        let mut t = self.t.clone()?;
        if let Some(h) = &self.held_text {
            if let Some(w) = t.texts.iter_mut().find(|w| w.id == h.id) {
                *w = h.clone();
            }
        }
        match &self.edit {
            Some(Edit::Trim { left, clip, frames, tool }) if *frames != 0 => {
                let _ = tool.apply(&mut t, *left, *clip, *frames);
            }
            Some(Edit::Inspect(i)) if i.changed() => {
                let mut n = t.clone();
                if i.apply(&mut n).is_ok() {
                    t = n;
                }
            }
            Some(Edit::Take { clip, pick }) => {
                let take = t.video().and_then(|v| v.clips.get(*clip)).and_then(|c| c.takes.get(pick.wrapping_sub(1))).cloned();
                if let Some(a) = take {
                    let _ = ops::swap_take(&mut t, *clip, &a);
                }
            }
            _ => {}
        }
        Some(t)
    }

    fn seek(&mut self, f: i64) {
        self.range_out = None;
        self.lib_leave();
        self.player = None;
        self.back = None;
        self.picked_text = None;
        let n = self.t.as_ref().map(|t| t.frames()).unwrap_or(1);
        self.frame = f.clamp(0, (n - 1).max(0));
    }

    fn neighbour_cut(&mut self, dir: i64) {
        let Some(t) = &self.t else { return };
        let ft = t.frame_ticks();
        let starts: Vec<i64> = t.video().map(|v| v.clips.iter().map(|c| c.at_ticks / ft).collect()).unwrap_or_default();
        let f = if dir > 0 { starts.iter().find(|s| **s > self.frame).copied().unwrap_or(t.frames() - 1) } else { starts.iter().rev().find(|s| **s < self.frame).copied().unwrap_or(0) };
        self.seek(f);
    }

    fn is_full(&self) -> bool {
        self.full && self.view == View::Cut
    }

    fn toggle_full(&mut self) {
        // A running preview was decoded at the old size, so it starts again at the new one.
        let playing = self.player.take().is_some() || self.preparing.take().is_some();
        let lib_playing = self.lib.as_mut().is_some_and(|l| l.playing());
        if let Some(l) = &mut self.lib {
            l.stop();
        }
        self.full = !self.full;
        self.drag = None;
        if playing {
            self.play_pause();
        } else if lib_playing {
            self.lib_space();
        }
    }

    fn play_pause(&mut self) {
        if self.air_space() {
            return;
        }
        self.lib_leave();
        if self.player.take().is_some() || self.preparing.take().is_some() || self.back.take().is_some() {
            return;
        }
        self.start_play(1.0);
    }

    /// Start playing the cut from the playhead at `rate` (negative: backward).
    fn start_play(&mut self, rate: f32) {
        self.range_out = None;
        let (Some(p), Some(t)) = (self.p.clone(), self.shown()) else { return };
        let from = if self.frame >= t.frames() - 1 { 0 } else { self.frame };
        // A pause and a play inside one run keep where the run began; stop goes back there.
        let began = self.run_from(false).unwrap_or(from);
        self.play_run = Some((began, self.frame));
        self.speed = rate;
        if let Some(pl) = self.live_play(&t, from, rate, None) {
            static TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if self.pics.inline && !TOLD.swap(true, std::sync::atomic::Ordering::SeqCst) {
                self.say("Playing without sound: the pictures travel through the terminal here, and sound can not");
            }
            self.frame = from;
            self.player = Some(pl);
            return;
        }
        self.speed = 1.0;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(media::preview(&p, &t).map_err(|e| e.to_string()));
        });
        self.preparing = Some((rx, from));
    }

    /// j and l: play that way, and faster each time it is pressed again.
    fn play_dir(&mut self, dir: f32) {
        self.lib_leave();
        if self.preparing.is_some() {
            return;
        }
        let cur = if self.player.is_some() || self.back.is_some() { self.speed } else { 0.0 };
        let r = keys::next_rate(cur, dir);
        if r < 0.0 {
            return self.start_back(r);
        }
        self.back = None;
        match &self.player {
            Some(pl) => {
                if pl.set_rate(r) {
                    self.speed = r;
                } else {
                    self.say("This cut plays at normal speed only where the engine does not play it");
                }
            }
            None => self.start_play(r),
        }
    }

    /// j: step the pictures backward at the cut's rate (times `rate`), by wall clock, so a slow picture is skipped, never waited for.
    fn start_back(&mut self, rate: f32) {
        let Some(t) = self.shown() else { return };
        let (w, h) = self.picture_size(self.preview_rect(), &t);
        if !self.live_hold(&t, w, h) {
            return self.say("This cut plays backward only where the engine plays it");
        }
        if self.frame <= 0 {
            return self.say("At the start of the cut");
        }
        self.player = None;
        self.play_run = None;
        self.speed = rate;
        let now = Instant::now();
        let Some(p) = &self.p else { return };
        let reel = engine::Back::new(engine::describe_light(p, &t), (w, h), t.frame_ticks(), self.frame, rate.abs().max(1.0) as i64);
        self.back = Some(BackRun { since: now, from: self.frame, last: now, serial: self.live.serial(), reel, seen: false });
    }

    /// One step of backward play, due by the clock. The pictures come from a reader that is a stretch ahead. Until its
    /// first one is there, and should it ever fail, the player steps back by itself, slower. A picture that is not there
    /// yet holds the run for a moment and never makes it jump.
    fn tick_back(&mut self) -> bool {
        let Some(run) = &mut self.back else { return false };
        // Only the cut view with nothing open steps; anything else ends it.
        if self.view != View::Cut || self.edit.is_some() || self.input.is_some() || self.settings || self.help || self.lib.is_some() {
            self.back = None;
            self.speed = 1.0;
            return true;
        }
        if run.serial != self.live.serial() {
            // another size or another cut: its pictures have to be read anew
            self.start_back(self.speed);
            return true;
        }
        let fps = self.t.as_ref().map(|t| t.fps()).unwrap_or(24.0);
        let speed = self.speed.abs().max(1.0) as f64;
        let due = run.from - (run.since.elapsed().as_secs_f64() * fps * speed) as i64;
        if due >= self.frame {
            return false;
        }
        let near = due.max(self.frame - 2 * speed as i64).max(0);
        let up = self.live.still.as_ref().is_some_and(|s| s.frame == self.frame);
        if let Some((f, img)) = run.reel.take(near, self.frame) {
            self.frame = f;
            self.live.still = Some(engine::Shot { serial: run.serial, frame: f, img });
            run.seen = true;
        } else if (!run.seen && up) || run.last.elapsed() > Duration::from_millis(if up { 700 } else { 1500 }) {
            self.frame = near;
        } else {
            return false;
        }
        run.last = Instant::now();
        if due < near {
            (run.since, run.from) = (run.last, self.frame);
        }
        if self.frame == 0 {
            self.back = None;
            self.speed = 1.0;
        }
        true
    }

    fn stop_play(&mut self) {
        self.range_out = None;
        self.lib_leave();
        self.player = None;
        self.back = None;
        self.preparing = None;
        self.speed = 1.0;
    }

    fn go_to_time(&mut self, text: &str) {
        let Some(fps) = self.t.as_ref().map(|t| t.fps().round() as i64) else { return };
        match keys::frame_of(text, fps) {
            Some(f) => self.seek(f),
            None => self.say("Type a time like 00:01:00:00, or just digits"),
        }
    }

    /// Final Cut keys, when asked for. True when the key was taken.
    fn key_layer(&mut self, k: &KeyEvent) -> bool {
        use keys::Act;
        let ctx = keys::Ctx { list_in_front: self.lib_visible() && !self.full && !self.library_assets().is_empty() };
        match keys::translate(self.keys, k, &ctx) {
            Act::Pass | Act::Esc => return false,
            Act::Forward => self.play_dir(1.0),
            Act::Backward => self.play_dir(-1.0),
            Act::Stop => self.stop_play(),
            Act::AudioLane => self.sound_lane = !self.sound_lane,
            Act::Library => self.library = !self.library,
            Act::ClipSettings => self.start_inspect(),
            // With an item in front the arrows step the item, so shift-arrows move it ten frames, as they move the cut.
            Act::Jump(n) if self.lib_visible() && !self.full && (self.lib.is_some() || self.lib_focus) && !self.library_assets().is_empty() => self.lib_step(n),
            Act::Jump(n) => self.seek(self.frame + n),
            Act::GoTo => {
                self.player = None;
                self.input = Some(Input::Goto { text: String::new() });
            }
            Act::Fit => self.zoom = 1,
            Act::CancelCountdown => self.cancel_countdown(),
            Act::MarkIn if self.lib_mark(false) => {}
            Act::MarkOut if self.lib_mark(true) => {}
            Act::MarkIn => {
                self.marking();
                self.mark.0 = Some(self.frame);
                if self.mark.1.is_some_and(|o| o <= self.frame) {
                    self.mark.1 = None;
                }
            }
            Act::MarkOut => {
                self.marking();
                self.mark.1 = Some(self.frame);
                if self.mark.0.is_some_and(|i| i >= self.frame) {
                    self.mark.0 = None;
                }
            }
            Act::RangeClip => match self.t.as_ref().zip(self.current_clip()).map(|(t, i)| {
                let (c, ft) = (&t.video().unwrap().clips[i], t.frame_ticks());
                (c.at_ticks / ft, c.end() / ft)
            }) {
                Some((a, b)) => {
                    self.marking();
                    self.mark = (Some(a), Some(b));
                }
                None => self.say("Nothing under the playhead"),
            },
            Act::PlayRange if self.lib_play_range() => {}
            Act::PlayRange => self.play_range(),
            Act::Loop => {
                self.looping = !self.looping;
                self.say(if self.looping { "Loop on: / plays the range round and round" } else { "Loop off" });
            }
            Act::Put(how) => self.lib_put(how),
            Act::Text => self.start_words(false),
            Act::TextAdd => self.start_words(true),
            Act::DropTo => self.cycle_drop_to(),
            Act::Export => self.open_export(),
            Act::Quit => self.quit = true,
            Act::Pick => self.pick_next(),
            Act::Nothing => {}
        }
        true
    }

    /// The marked range as frames, in to out (the out is the first frame left out). One mark alone runs to the cut's end or start.
    fn range(&self) -> Option<(i64, i64)> {
        let n = self.t.as_ref().map(|t| t.tracks.iter().filter(|k| k.kind == "video").flat_map(|k| &k.clips).map(|c| c.end()).max().unwrap_or(0) / t.frame_ticks())?;
        let (a, b) = (self.mark.0.unwrap_or(0), self.mark.1.unwrap_or(n));
        (self.mark != (None, None) && b > a).then_some((a, b.min(n)))
    }

    /// `/`: play the range from its in, and stop at its out (or go round again with ctrl-l).
    fn play_range(&mut self) {
        let Some((a, b)) = self.range() else { return self.say("Mark a range first: i for the in, o for the out") };
        self.play_span(a, b);
    }

    /// Play frames `a` up to `b` of what is shown, stopping at `b` (or round again while looping).
    fn play_span(&mut self, a: i64, b: i64) {
        self.lib_leave();
        self.player = None;
        self.back = None;
        self.preparing = None;
        let (Some(t), true) = (self.shown(), true) else { return };
        self.speed = 1.0;
        self.play_run = Some((a, a));
        match self.live_play(&t, a, 1.0, Some((a, b, self.looping))) {
            Some(pl) => {
                self.range_out = (!self.looping).then_some(b);
                self.frame = a;
                self.player = Some(pl);
            }
            None => {
                self.play_run = None;
                self.say("A range plays only where the engine plays this cut");
            }
        }
    }

    fn cancel_countdown(&mut self) {
        self.deadline = None;
        self.say("Countdown cancelled; your changes are saved");
    }

    fn main_loop(&mut self) -> Result<()> {
        let mut dirty = true;
        while !self.quit {
            if dirty {
                self.draw()?;
                dirty = false;
            }
            let wait = if self.air.moving() || self.forming.gliding() || self.fly.is_some() || !self.movers.is_empty() || self.slide.is_some() || self.arrived.is_some() || self.model.as_ref().is_some_and(|m| m.spin) {
                16
            } else if !self.act_new.is_empty() || self.flash.is_some() {
                16
            } else if self.frames.pending() || (self.player.is_none() && (self.live.waiting() || self.live.arrived())) || self.lib_deck.as_ref().is_some_and(|d| d.looking() || d.has_shot()) {
                1
            } else if self.player.is_some() || self.back.is_some() || self.lib.as_ref().is_some_and(|l| l.player.is_some()) {
                4
            } else if self.preparing.is_some() || self.lib.as_ref().is_some_and(|l| l.starting.is_some() || l.sound.is_some()) || self.building.is_some() || self.thumbs.pending() || self.model.as_ref().is_some_and(|m| m.loading.is_some() || m.rendering.is_some()) {
                40
            } else if self.deadline.is_some() || self.exporting.is_some() {
                250
            } else {
                300
            };
            if event::poll(Duration::from_millis(wait))? {
                // Take everything queued before drawing, so held keys never build a backlog.
                loop {
                    match event::read()? {
                        Event::Key(k) if k.kind != KeyEventKind::Release => {
                            let was = self.frame;
                            self.key(k);
                            self.pick_follows();
                            self.end_run_if_moved(was);
                        }
                        Event::Mouse(m) => {
                            let was = self.frame;
                            self.mouse(m);
                            self.pick_follows();
                            self.end_run_if_moved(was);
                        }
                        Event::Resize(..) => {
                            self.g = geometry();
                            self.air.loss_warning_drawn = false;
                            self.prev = None;
                            self.player = None;
                            write!(self.out, "\x1b[2J")?;
                            self.pics.clear(&mut self.out)?;
                        }
                        Event::Paste(s) => self.paste(&s),
                        Event::FocusLost => {
                            self.drag = None;
                            self.held_text = None;
                        }
                        _ => {}
                    }
                    if !event::poll(Duration::ZERO)? {
                        break;
                    }
                }
                if let Some(d) = &mut self.deadline {
                    if self.release == Release::Auto {
                        *d = Instant::now() + self.quiet;
                    }
                }
                dirty = true;
            }
            dirty |= self.tick()?;
        }
        Ok(())
    }

    fn tick(&mut self) -> Result<bool> {
        let mut dirty = self.thumbs.poll();
        dirty |= self.frames.poll();
        dirty |= self.player.is_none() && self.live.arrived();
        // Playing past the picked clip ends the pick.
        dirty |= self.pick_follows();
        dirty |= self.tick_back();
        dirty |= self.tick_hear();
        dirty |= self.tick_lib()?;
        dirty |= self.lib_deck.as_ref().is_some_and(|d| d.has_shot()) && self.lib.as_ref().is_some_and(|l| l.player.is_none());
        if let Some((rx, from)) = &self.preparing {
            let from = *from;
            if let Ok(r) = rx.try_recv() {
                self.preparing = None;
                dirty = true;
                match r {
                    Ok(path) => {
                        if let Some(t) = self.t.clone() {
                            let (w, h) = self.picture_size(self.preview_rect(), &t);
                            self.frame = from;
                            match Player::start(&path, from, t.fps(), w, h, !self.pics.inline) {
                                Ok(pl) => self.player = Some(pl),
                                Err(e) => {
                                    // Nothing played, so there is no run for Pause to be lit on.
                                    self.play_run = None;
                                    self.fail(format!("Preview failed: {e}"))
                                }
                            }
                        }
                    }
                    Err(e) => {
                        self.play_run = None;
                        self.fail(format!("Preview failed: {e}"))
                    }
                }
            }
        }
        if let Some(pl) = &mut self.player {
            match pl.step() {
                Step::Wait => {}
                Step::End => {
                    self.player = None;
                    // A range played to its out rests on the out, as in Final Cut.
                    if let Some(o) = self.range_out.take() {
                        self.frame = o.min(self.t.as_ref().map(|t| t.frames() - 1).unwrap_or(o));
                    }
                    // Played out: that run is over. Play starts over from the top, and Stop goes to the start.
                    self.play_run = None;
                    self.air_edge(None);
                    dirty = true;
                }
                Step::Frame(f, _) if self.air_edge(Some(f)) => dirty = true,
                Step::Frame(f, img) => {
                    let n = self.t.as_ref().map(|t| t.frames()).unwrap_or(1);
                    self.frame = f.min(n - 1);
                    if let Some(run) = &mut self.play_run {
                        run.1 = self.frame;
                    }
                    let began = Instant::now();
                    let r = fit(self.g, self.preview_rect(), img.w, img.h);
                    write!(self.out, "\x1b[?2026h")?;
                    self.pics.show(&mut self.out, SLOT_MAIN, &format!("play{f}"), r, 0, || Some(img))?;
                    self.draw_text()?;
                    let mut live = vec![];
                    if !self.is_full() {
                        if let Some(t) = self.shown() {
                            self.draw_strip(&t, &mut live)?;
                            self.draw_forming(&mut live)?;
                            self.draw_tag(&t, &mut live)?;
                        }
                        self.draw_head(&mut live)?;
                    }
                    write!(self.out, "\x1b[?2026l")?;
                    self.out.flush()?;
                    crate::gfx::frame_took(began);
                }
            }
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) && !self.busy() && self.view != View::Gallery {
            if self.release == Release::Live {
                self.act();
            } else {
                self.send();
            }
            dirty = true;
        } else if self.deadline.is_some() && self.player.is_none() {
            dirty = true;
        }
        dirty |= self.air.moving();
        dirty |= self.tick_movers();
        dirty |= self.tick_forming();
        dirty |= self.tick_activity();
        dirty |= self.tick_modes();
        dirty |= self.tick_export();
        dirty |= self.tick_screens();
        dirty |= self.tick_film();
        if let Some(f) = &self.fly {
            // End the flight here, so the redraw that follows already shows the clip at rest.
            let pop = if f.pop { extra::POP } else { 0.0 };
            if f.clips.is_empty() || f.start.elapsed().as_secs_f64() > pop + 0.75 + f.clips.len() as f64 * 0.09 {
                self.fly = None;
            }
            dirty = true;
        }
        if let Some((_, at, secs)) = &self.slide {
            if at.elapsed().as_secs_f64() > *secs {
                self.slide = None;
            }
            dirty = true;
        }
        if let Some((_, at)) = &self.arrived {
            if at.elapsed().as_secs_f64() > 1.7 {
                self.arrived = None;
            }
            dirty = true;
        }
        if self.poll_model() {
            dirty = true;
        }
        if let Some(m) = &mut self.model {
            if m.spin && m.shot.is_none() && m.mesh.is_some() {
                m.cam.orbit(-3.0, 0.0);
                dirty = true;
                std::thread::sleep(Duration::from_millis(14));
            }
        }
        if let Some(rx) = &self.building {
            let mut over = false;
            loop {
                match rx.try_recv() {
                    Ok(Ok((i, n))) => {
                        let m = if i == 0 { format!("{n} heavy file{}: making light copies; exports use the originals", if n == 1 { "" } else { "s" }) } else { format!("Light copy {i} of {n} ready") };
                        self.msg = (m, false, Instant::now());
                        self.light_sig.clear();
                        over = i == n;
                        dirty = true;
                    }
                    Ok(Err(e)) => {
                        self.msg = (e, true, Instant::now());
                        dirty = true;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(_) => {
                        over = true;
                        break;
                    }
                }
            }
            if over {
                self.building = None;
            }
        }
        if self.polled.elapsed() > Duration::from_millis(250) {
            self.polled = Instant::now();
            dirty |= self.poll_project();
        }
        if self.sent.is_some_and(|s| s.elapsed() > Duration::from_secs(6)) {
            self.sent = None;
            dirty = true;
        }
        if !self.msg.0.is_empty() && self.msg.2.elapsed() > Duration::from_secs(6) {
            self.msg.0.clear();
            dirty = true;
        }
        Ok(dirty)
    }

    // ───────────────────────── input ─────────────────────────

    fn key(&mut self, k: KeyEvent) {
        self.lib_order_sync();
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            // Leaving never throws away what was being changed; undo takes it back next time.
            self.keep_edit();
            self.quit = true;
            return;
        }
        // the find box takes every letter typed into it, even the ones that mean something elsewhere (R , ?)
        if self.key_find(&k) {
            return;
        }
        if self.input.is_some() {
            return self.key_input(k);
        }
        // Words typed into a scene take every letter too.
        if self.view == View::Cut && !self.help && !self.settings && self.scene_typing() {
            if !(k.modifiers.contains(KeyModifiers::CONTROL) && self.key_film(&k)) {
                self.key_scene(k);
            }
            return;
        }
        if (self.settings || self.help) && self.air_brake(&k) {
            (self.settings, self.taste, self.help) = (false, None, false);
        }
        if self.settings {
            return self.key_settings(k);
        }
        if k.code == KeyCode::Char(',') && self.view != View::Model {
            (self.settings, self.taste, self.taste_says) = (true, None, self.taste_state());
            return;
        }
        if k.code == KeyCode::Char('R') && self.p.is_some() && matches!(self.view, View::Cut | View::Activity | View::Pipeline) {
            self.show_renders = !self.show_renders;
            self.pop_until = None;
            self.unseen = 0;
            return;
        }
        if self.help {
            self.help_page += 1;
            self.help = k.code == KeyCode::Char('?') && self.help_page < self.help_pages();
            return;
        }
        if k.code == KeyCode::Char('?') {
            (self.help, self.help_page) = (true, 0);
            return;
        }
        if self.view == View::Cut && self.air_gate(&k) {
            return;
        }
        match self.view {
            View::Gallery => self.key_gallery(k),
            View::Cut => self.key_cut(k),
            View::Compare => self.key_compare(k),
            View::Board => self.key_board(k),
            View::Export => self.key_export(k),
            View::Pipeline => self.key_pipeline(k),
            View::Activity => self.key_activity(k),
            View::Model => {
                if k.code != KeyCode::Enter || !self.keep_shot() {
                    self.key_model(k)
                }
            }
        }
    }

    fn key_input(&mut self, k: KeyEvent) {
        let Some(mut i) = self.input.take() else { return };
        if k.code == KeyCode::Enter {
            if let Input::Words { id, frame, text } = i {
                return self.keep_words(id, frame, text);
            }
            if let Input::Marker { frame, text } = i {
                return self.commit("edit", move |t| crate::edit::marker(t, frame, Some(text.trim()).filter(|s| !s.is_empty())));
            }
            if let Input::Goto { text } = i {
                return self.go_to_time(&text);
            }
        }
        let goto = matches!(i, Input::Goto { .. });
        let text = match &mut i {
            Input::Note { text, .. } | Input::Card { text, .. } | Input::Words { text, .. } | Input::Marker { text, .. } | Input::Goto { text } => text,
        };
        match k.code {
            KeyCode::Esc => return,
            KeyCode::Backspace => {
                text.pop();
            }
            KeyCode::Tab => {
                if let Input::Note { keep, .. } = &mut i {
                    *keep = !*keep;
                }
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) && (!goto || c.is_ascii_digit() || matches!(c, ':' | ';' | '.')) => text.push(c),
            KeyCode::Enter => {
                if text.trim().is_empty() {
                    self.fail("A note needs text");
                } else {
                    match i {
                        Input::Note { start, end, text, keep } => {
                            if !self.committed("note", |t| ops::add_note(t, start, end, &text, keep)) {
                                // Their words are never lost: enter tries again, on the cut as it is now.
                                self.input = Some(Input::Note { start, end, text, keep });
                                return;
                            }
                            self.mark = (None, None);
                        }
                        Input::Card { kind, text } => {
                            let (body, path) = if kind == "link" { (text.rsplit('/').next().unwrap_or(&text).to_string(), Some(text.clone())) } else { (text.clone(), None) };
                            let kind = if path.as_deref().is_some_and(is_image) { "image" } else { kind };
                            self.commit("board", |t| ops::add_card(t, kind, &body, path));
                        }
                        Input::Words { .. } | Input::Marker { .. } | Input::Goto { .. } => {}
                    }
                    return;
                }
            }
            _ => {}
        }
        self.input = Some(i);
    }

    fn open_pick(&mut self) {
        let Some(c) = self.cards.get(self.pick) else { return };
        if let Err(e) = Project::open(&c.dir).and_then(|p| self.open(p)) {
            self.fail(e);
        }
    }

    fn current_clip(&self) -> Option<usize> {
        self.t.as_ref()?.clip_at(self.frame)
    }

    fn start_trim(&mut self) {
        let (Some(t), Some(i)) = (&self.t, self.current_clip()) else { return };
        let v = t.video().unwrap();
        let ft = t.frame_ticks();
        let c = &v.clips[i];
        let into = self.frame - c.at_ticks / ft;
        // The cut nearest the playhead.
        let left = if (into < c.duration_ticks / ft / 2 && i > 0) || i + 1 == v.clips.len() { i.checked_sub(1) } else { Some(i) };
        match left {
            Some(left) => {
                self.player = None;
                self.trim_typed.clear();
                let b = v.clips[left + 1].at_ticks / ft;
                self.edit = Some(Edit::Trim { left, clip: i, frames: 0, tool: Tool::Ripple });
                self.frame = b;
            }
            None => self.say("Only one clip; nothing to roll"),
        }
    }

    fn nudge(&mut self, d: i64) {
        let Some(Edit::Trim { left, clip, frames, tool }) = self.edit else { return };
        let Some(mut t) = self.t.clone() else { return };
        let n = frames + d;
        if n != 0 {
            if let Err(e) = tool.apply(&mut t, left, clip, n) {
                return self.fail(e);
            }
        }
        self.edit = Some(Edit::Trim { left, clip, frames: n, tool });
        self.show_trim(&t, left, clip, tool, n);
    }

    /// The playhead goes to the edge being moved, on the side that changes.
    fn show_trim(&mut self, t: &Timeline, left: usize, clip: usize, tool: Tool, n: i64) {
        let (v, ft) = (t.video().unwrap(), t.frame_ticks());
        let start = |i: usize| v.clips.get(i).map(|c| c.at_ticks / ft);
        let f = match tool {
            Tool::Slip | Tool::Slide => start(clip),
            Tool::Sound => start(left + 1).map(|f| (f + n).max(0)),
            _ => start(left + 1),
        };
        self.frame = f.unwrap_or(self.frame).clamp(0, (t.frames() - 1).max(0));
        self.trim_at = self.frame;
    }

    fn next_tool(&mut self) {
        let Some(Edit::Trim { left, clip, tool, .. }) = self.edit else { return };
        let tool = tool.next();
        self.trim_typed.clear();
        self.edit = Some(Edit::Trim { left, clip, frames: 0, tool });
        if let Some(t) = self.t.clone() {
            self.show_trim(&t, left, clip, tool, 0);
        }
    }

    fn keep_edit(&mut self) {
        self.trim_typed.clear();
        match self.edit.take() {
            Some(Edit::Trim { left, clip, frames, tool }) if frames != 0 => self.commit("edit", move |t| tool.apply(t, left, clip, frames)),
            Some(Edit::Inspect(i)) if i.changed() => self.commit("edit", move |t| i.apply(t)),
            Some(Edit::Take { clip, pick }) if pick > 0 => {
                let take = self.t.as_ref().and_then(|t| t.video()).and_then(|v| v.clips.get(clip)).and_then(|c| c.takes.get(pick - 1)).cloned();
                if let Some(a) = take {
                    self.commit("edit", move |t| ops::swap_take(t, clip, &a));
                    let id = self.t.as_ref().and_then(|t| t.video()).and_then(|v| v.clips.get(clip)).map(|c| c.id.clone());
                    self.launch(id.into_iter().collect(), false);
                }
            }
            _ => {}
        }
    }

    fn key_cut(&mut self, k: KeyEvent) {
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        if self.key_film(&k) {
            return;
        }
        if let Some(Edit::Inspect(_)) = &self.edit {
            return self.key_inspect(k);
        }
        if let Some(Edit::Scene(_)) = &self.edit {
            return self.key_scene(k);
        }
        if self.key_trim_typed(&k) {
            return;
        }
        if let Some(e) = &mut self.edit {
            match (k.code, e) {
                (KeyCode::Char('t') | KeyCode::Tab, Edit::Trim { .. }) => self.next_tool(),
                (KeyCode::Esc, _) => {
                    self.edit = None;
                    self.trim_typed.clear();
                    self.say("Left as it was");
                }
                (KeyCode::Enter, _) => self.keep_edit(),
                (KeyCode::Left, Edit::Trim { .. }) => self.nudge(if shift { -trim::SHIFT_TRIM } else { -1 }),
                (KeyCode::Right, Edit::Trim { .. }) => self.nudge(if shift { trim::SHIFT_TRIM } else { 1 }),
                (KeyCode::Char(' '), _) => self.play_pause(),
                (KeyCode::Left | KeyCode::Up, Edit::Take { clip, pick }) | (KeyCode::Right | KeyCode::Down | KeyCode::Char('s'), Edit::Take { clip, pick }) => {
                    let n = self.t.as_ref().and_then(|t| t.video()).and_then(|v| v.clips.get(*clip)).map(|c| c.takes.len() + 1).unwrap_or(1);
                    *pick = if matches!(k.code, KeyCode::Left | KeyCode::Up) { (*pick + n - 1) % n } else { (*pick + 1) % n };
                }
                _ => {}
            }
            return;
        }
        if self.key_layer(&k) {
            return;
        }
        if self.full && k.code == KeyCode::Esc {
            return self.toggle_full();
        }
        if k.code == KeyCode::Esc && self.lib.is_some() {
            return self.lib_leave();
        }
        if self.lib_visible() && !self.full && self.key_library(k) {
            return;
        }
        match k.code {
            KeyCode::Char('l') => self.library = !self.library,
            KeyCode::Char('k') => self.sound_lane = !self.sound_lane,
            KeyCode::Char('z') => self.toggle_full(),
            KeyCode::Char('h') => self.go_tab('h'),
            KeyCode::Char('U') => self.undo_agent_turn(),
            KeyCode::Char('w') => self.start_words(false),
            KeyCode::Char('W') => self.start_words(true),
            KeyCode::Char('p') => {
                self.player = None;
                self.view = View::Pipeline;
            }
            KeyCode::Char('P') => self.toggle_proxies(),
            KeyCode::Char('B') => self.open_in_blockout(),
            KeyCode::Char('a') => self.act(),
            KeyCode::Char('T') => self.cycle_transition(),
            KeyCode::Char('F') => self.cycle_format(),
            KeyCode::Char('f') => self.toggle_fit(),
            KeyCode::Char('d') => self.cycle_drop_to(),
            KeyCode::Delete | KeyCode::Backspace => self.delete_here(),
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc if self.pick_clear() => self.say("Nothing picked"),
            KeyCode::Esc if self.keys == keys::Layout::Fcp && self.mark == (None, None) => {}
            KeyCode::Char('g') | KeyCode::Esc => {
                if self.mark != (None, None) {
                    self.mark = (None, None);
                } else {
                    self.deadline = None;
                    self.load_gallery();
                }
            }
            KeyCode::Char(' ') if self.lib.is_some() => self.lib_space(),
            KeyCode::Char(' ') => self.play_pause(),
            KeyCode::Left if shift => self.neighbour_cut(-1),
            KeyCode::Right if shift => self.neighbour_cut(1),
            KeyCode::Left => self.seek(self.frame - 1),
            KeyCode::Right => self.seek(self.frame + 1),
            KeyCode::Up => self.neighbour_cut(-1),
            KeyCode::Down => self.neighbour_cut(1),
            KeyCode::Home => self.seek(0),
            KeyCode::End => self.seek(i64::MAX),
            KeyCode::Char('[') => {
                self.marking();
                self.mark.0 = Some(self.frame);
            }
            KeyCode::Char(']') => {
                self.marking();
                self.mark.1 = Some(self.frame + 1);
            }
            KeyCode::Char('n') => {
                self.player = None;
                let (start, end) = match self.mark {
                    (Some(a), Some(b)) if b > a => (a, Some(b)),
                    (Some(a), _) if self.frame > a => (a, Some(self.frame + 1)),
                    _ => (self.frame, None),
                };
                self.frame = start;
                self.input = Some(Input::Note { start, end, text: String::new(), keep: true });
            }
            KeyCode::Char('V') => {
                let (Some(p), Some(t)) = (&self.p, &self.t) else { return };
                match p.approve(&t.revision_id) {
                    Ok(()) => {
                        let line = format!("Approved {} · v shows what changed since", t.revision_id);
                        self.say(line)
                    }
                    Err(e) => self.fail(e),
                }
            }
            KeyCode::Char('C') => {
                let f = self.frame;
                self.commit("edit", move |t| ops::split(t, f));
            }
            KeyCode::Char('{') | KeyCode::Char('}') => {
                let (f, head) = (self.frame, k.code == KeyCode::Char('{'));
                // After cutting off the start, the playhead follows the clip to where it now begins.
                let start = self.current_clip().and_then(|i| self.t.as_ref().map(|t| t.video().unwrap().clips[i].at_ticks / t.frame_ticks()));
                let off_main = matches!(self.picked_clip(), Some(("overlay" | "sound", ..)));
                self.commit("edit", move |t| ops::trim_to(t, f, head));
                if let (true, Some(s)) = (head, start) {
                    self.seek(s);
                }
                if off_main {
                    self.trim_note();
                }
            }
            KeyCode::Char('t') => {
                self.start_trim();
                self.trim_note();
            }
            KeyCode::Char('s') => match self.current_clip() {
                Some(i) if self.t.as_ref().is_some_and(|t| !t.video().unwrap().clips[i].takes.is_empty()) => {
                    self.player = None;
                    self.edit = Some(Edit::Take { clip: i, pick: 1 });
                }
                _ => self.say("No other take for this shot"),
            },
            KeyCode::Char('<') | KeyCode::Char('>') | KeyCode::Char('.') => {
                if let Some(i) = self.current_clip() {
                    let to = if k.code == KeyCode::Char('<') { i.checked_sub(1) } else { Some(i + 1) };
                    if let Some(to) = to {
                        let at = |t: &Timeline, i: usize| t.video().and_then(|v| v.clips.get(i)).map(|c| (c.id.clone(), c.at_ticks / t.frame_ticks()));
                        let was = self.t.as_ref().and_then(|t| at(t, i));
                        self.commit("edit", move |t| ops::move_clip(t, i, to));
                        // The playhead travels with the clip, so the next press moves the same one on.
                        if let (Some((id, a)), Some((now, b))) = (was, self.t.as_ref().and_then(|t| at(t, to))) {
                            if id == now {
                                self.frame = (self.frame + b - a).max(0);
                            }
                        }
                    }
                }
            }
            KeyCode::Char('i') => self.start_inspect(),
            KeyCode::Char('M') => self.mark_here(),
            KeyCode::Char('\'') => self.next_marker(1),
            KeyCode::Char(';') => self.next_marker(-1),
            KeyCode::Char('N') => {
                self.snap = !self.snap;
                self.say(if self.snap { "Snapping on: drags catch on cuts and markers" } else { "Snapping off" });
            }
            KeyCode::Char('Y') => self.step_back(true),
            KeyCode::Char('u') => self.undo_last(),
            KeyCode::Char('+') | KeyCode::Char('=') => self.zoom = (self.zoom * 2).min(16),
            KeyCode::Char('-') => self.zoom = (self.zoom / 2).max(1),
            KeyCode::Char('m') => self.cycle_send(),
            KeyCode::Char('S') => self.send(),
            KeyCode::Char('x') => self.cancel_countdown(),
            KeyCode::Char('r') => {
                let f = self.frame;
                self.commit("board", move |t| {
                    let ft = t.frame_ticks();
                    let n = t.notes.iter_mut().filter(|n| n.state == "open").min_by_key(|n| (n.start_ticks / ft - f).abs()).ok_or_else(|| anyhow!("no open note"))?;
                    n.state = "done".into();
                    Ok(format!("resolved note {}", n.id))
                });
            }
            KeyCode::Char('c') | KeyCode::Char('v') => self.compare(),
            KeyCode::Char('b') => {
                self.player = None;
                self.view = View::Board;
            }
            KeyCode::Char('e') => self.open_export(),
            _ => {}
        }
    }

    fn cycle_drop_to(&mut self) {
        self.drop_to = match self.drop_to {
            DropTo::Timeline => DropTo::Top,
            DropTo::Top => DropTo::Library,
            DropTo::Library => DropTo::Timeline,
        };
        self.say(format!("Dropped files go {}", self.drop_to.label()));
    }

    fn open_export(&mut self) {
        self.player = None;
        if self.exporting.is_none() {
            self.receipt = None;
            self.export_end = None;
        }
        self.view = View::Export;
        self.aim_export();
    }

    fn compare(&mut self) {
        let Some(t) = &self.t else { return };
        let rev = self.pending.last().map(|e| e.revision.clone()).or_else(|| self.p.as_ref().and_then(|p| p.approved()).filter(|r| *r != t.revision_id)).or_else(|| t.parent_revision_id.clone());
        let Some(rev) = rev else { return self.say("No other version yet") };
        self.compare_to(&rev);
    }

    /// Your cut beside another version of it.
    fn compare_to(&mut self, rev: &str) {
        let (Some(p), Some(t)) = (&self.p, &self.t) else { return };
        match p.load(rev) {
            Ok(o) => {
                // Land on the first frame that looks different.
                let other = |f: &i64| picture_at(t, *f) != picture_at(&o, *f);
                if let Some(f) = (0..t.frames().min(o.frames())).find(other) {
                    // A scene made of code starts empty and fills up: its middle says more.
                    let ft = t.frame_ticks();
                    let clip = t.film.as_ref().and_then(|_| t.video()?.clips.get(t.clip_at(f)?));
                    self.code.probe = clip.map(|c| screens::places(c.at_ticks / ft, c.duration_ticks / ft).into_iter().filter(|m| *m < o.frames() && other(m)).collect()).unwrap_or_default();
                    self.frame = self.code.probe.first().copied().unwrap_or(f);
                }
                self.stale = (self.p.as_ref().is_some_and(|p| self.pending.iter().any(|e| e.revision == o.revision_id) && p.behind(&o.revision_id)), false);
                self.other = Some(o);
                self.player = None;
                self.view = View::Compare;
            }
            Err(e) => self.fail(e),
        }
    }

    fn key_compare(&mut self, k: KeyEvent) {
        self.code.probe.clear();
        let is_proposal = self.other.as_ref().is_some_and(|o| self.pending.iter().any(|e| e.revision == o.revision_id));
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => self.view = std::mem::replace(&mut self.back_to, View::Cut),
            KeyCode::Left => self.seek(self.frame - 1),
            KeyCode::Right => self.seek(self.frame + 1),
            KeyCode::Up => self.neighbour_cut(-1),
            KeyCode::Down => self.neighbour_cut(1),
            KeyCode::Char('x') => self.cmp_view = (self.cmp_view + 1) % 3,
            KeyCode::Enter if is_proposal && self.stale.0 && !self.stale.1 => {
                self.stale.1 = true;
                self.say("This cut is older than your last edits and would replace them · enter again to take it");
            }
            KeyCode::Enter if is_proposal => {
                let (Some(p), Some(o), Some(old)) = (self.p.clone(), self.other.take(), self.t.clone()) else { return };
                match p.accept(&o.revision_id) {
                    Ok(n) => {
                        let changed: Vec<&crate::model::Clip> = n.video().map(|v| v.clips.iter().filter(|c| !old.video().unwrap().clips.iter().any(|x| same(x, c))).take(3).collect()).unwrap_or_default();
                        if let Some(c) = changed.first() {
                            self.frame = c.at_ticks / n.frame_ticks();
                        }
                        self.set_cut(n);
                        self.pending = p.pending();
                        self.view = View::Cut;
                        let at = self.frame;
                        self.agent_changed(&old);
                        self.frame = at;
                        self.say("New cut taken");
                    }
                    Err(e) => self.fail(e),
                }
            }
            KeyCode::Char('d') if is_proposal => {
                if let (Some(p), Some(o)) = (&self.p, self.other.take()) {
                    let _ = p.log("dismissed", &o.revision_id, "human", &o.revision_id);
                    self.pending = p.pending();
                    self.view = View::Cut;
                }
            }
            KeyCode::Char('u') => {
                let (Some(o), Some(t)) = (&self.other, &self.t) else { return };
                let Some(ob) = o.clip_at(self.frame).map(|i| o.video().unwrap().clips[i].clone()) else { return };
                let Some(i) = t.video().unwrap().clips.iter().position(|c| c.name == ob.name) else { return self.say("This shot is not in your cut") };
                self.commit("edit", move |t| {
                    let v = t.tracks.iter().position(|t| t.kind == "video").unwrap();
                    if t.tracks[v].clips[i].asset_id != ob.asset_id {
                        ops::swap_take(t, i, &ob.asset_id)?;
                    }
                    let d = (ob.source_in_ticks - t.tracks[v].clips[i].source_in_ticks) / t.frame_ticks();
                    if d != 0 {
                        ops::slip(t, i, d)?;
                    }
                    Ok(format!("took {} from {}", ob.name, "the other version"))
                });
                self.view = View::Cut;
                let id = self.t.as_ref().and_then(|t| t.video()).and_then(|v| v.clips.get(i)).map(|c| c.id.clone());
                self.launch(id.into_iter().collect(), false);
            }
            _ => {}
        }
    }

    /// The Final Cut document of the export just written.
    fn final_cut_file(&self) -> Option<PathBuf> {
        self.receipt.as_ref().filter(|r| r.target == "fcp").and_then(|r| r.files.iter().find(|f| f.extension().is_some_and(|e| e == "fcpxml")).cloned())
    }

    /// The insert position on the main track nearest a column.
    fn drop_index(&self, col: u16) -> usize {
        let f = self.frame_at_col(col);
        self.t.as_ref().map(|t| crate::add::insert_index(t, f)).unwrap_or(0)
    }

    /// A hand move: the new order is on screen first, then saved. Saving flushes to disk and takes
    /// about 40 ms; the drop must not wait for it.
    fn drop_clip(&mut self, from: usize, to: usize) {
        let Some(old) = self.t.clone() else { return };
        let mut next = old.clone();
        if ops::move_clip(&mut next, from, to).is_ok() {
            // The clip just dropped is already where the hand put it; only the others make room.
            let held = old.video().and_then(|v| v.clips.get(from)).map(|c| c.id.clone()).unwrap_or_default();
            let mut before = extra::places(&old);
            before.remove(&held);
            self.slide = Some((before, Instant::now(), extra::DROP));
            self.dropping = Some(next);
            if let Err(e) = self.draw() {
                self.fail(e);
            }
            self.dropping = None;
        }
        let moving = self.slide.take();
        let was = old.revision_id.clone();
        self.commit("edit", move |t| ops::move_clip(t, from, to));
        if self.t.as_ref().is_some_and(|t| t.revision_id != was) {
            self.slide = moving;
        }
    }

    fn frame_at_col(&self, x: u16) -> i64 {
        let (_, _, x0, w, first, span) = self.lane;
        let x = x.clamp(x0, x0 + w.saturating_sub(1)) - x0;
        let n = self.t.as_ref().map(|t| t.frames()).unwrap_or(1);
        (first + x as i64 * span / w.max(1) as i64).clamp(0, (n - 1).max(0))
    }

    fn mouse(&mut self, m: MouseEvent) {
        if self.input.is_some() {
            return;
        }
        self.mouse_at = (m.column, m.row);
        if self.is_full() && !matches!(m.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) {
            // The picture is the whole screen, so a tap on it plays or pauses, as on any video; the buttons on the last row say more.
            // Not while the help or the "make the pane bigger" line is what is on screen: a tap there is not on the picture.
            let picture_showing = !self.help && self.g.cols >= 56 && self.g.rows >= 20;
            if picture_showing && matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                match transport::hit(&self.transport, m.column, m.row) {
                    Some(b) => self.press_transport(b),
                    None if m.row + 1 < self.g.rows => {
                        let b = if self.is_playing() { transport::Btn::Pause } else { transport::Btn::Play };
                        self.press_transport(b);
                    }
                    None => {}
                }
            }
            return;
        }
        if self.view == View::Model {
            return self.mouse_model(m);
        }
        if m.row == 0 && matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) && matches!(self.view, View::Gallery | View::Activity | View::Pipeline) && self.click_tab(m.column) {
            return;
        }
        match (self.view, m.kind) {
            (View::Gallery, _) => self.mouse_gallery(m),
            (View::Cut, MouseEventKind::Down(MouseButton::Left)) => {
                if m.row == self.g.rows - 2 && m.column < 22 {
                    return if self.air.on() { self.play_pause() } else { self.act() };
                }
                if let Some(b) = transport::hit(&self.transport, m.column, m.row) {
                    return self.press_transport(b);
                }
                if self.air.running() {
                    self.air_hold();
                }
                if self.library {
                    if let Some(n) = self.lib_rows.iter().position(|(_, r)| m.column >= r.x && m.column < r.x + r.w && m.row >= r.y && m.row < r.y + r.h) {
                        self.lib_sel = self.lib_top + n;
                        self.lib_focus = true;
                        self.drag = Some(Drag::Asset { row: n, moving: false });
                        return;
                    }
                }
                let (top, bottom, x0, w, first, span) = self.lane;
                if m.row < top && self.press_word_picture(m.column, m.row) {
                    return;
                }
                if m.row < top || m.row > bottom || m.column < x0 {
                    return;
                }
                // A press on the timeline brings the picture back to the playhead.
                self.lib_leave();
                let settings = matches!(self.edit, Some(Edit::Inspect(_) | Edit::Scene(_)));
                if settings {
                    self.keep_edit();
                }
                self.edit = None;
                self.picked = None;
                if self.word_row.0 != 0 && m.row == self.word_row.0 {
                    return self.press_word_row(m.column);
                }
                self.picked_text = None;
                let f = self.frame_at_col(m.column);
                let lane = self.lanes.iter().find(|(_, y, rows)| m.row >= *y && m.row < y + rows).map(|l| l.0);
                let Some(t) = self.t.clone() else { return };
                let ft = t.frame_ticks();
                let main = t.tracks.iter().position(|k| k.kind == "video");
                if lane.is_some() && lane == main {
                    let col = |fr: i64| x0 as i64 + (fr - first) * w as i64 / span.max(1);
                    let v = t.video().unwrap();
                    // A press on a cut drags the cut; a press on a clip picks the clip up.
                    if let Some(i) = v.clips.iter().skip(1).position(|c| (col(c.at_ticks / ft) - m.column as i64).abs() <= 1) {
                        self.player = None;
                        self.edit = Some(Edit::Trim { left: i, clip: i, frames: 0, tool: Tool::Ripple });
                        self.drag = Some(Drag::Roll { from: f });
                        self.frame = v.clips[i + 1].at_ticks / ft;
                        return;
                    }
                    self.seek(f);
                    self.mark = (None, None);
                    if settings {
                        return self.start_inspect();
                    }
                    if let Some(i) = t.clip_at(self.frame) {
                        self.drag = Some(Drag::Clip { index: i, col: m.column, moving: false });
                    }
                    return;
                }
                self.seek(f);
                self.mark = (None, None);
                if let Some(i) = lane {
                    let k = &t.tracks[i];
                    if let Some(c) = k.clips.iter().position(|c| f * ft >= c.at_ticks && f * ft < c.at_ticks + c.duration_ticks) {
                        if !k.locked {
                            self.picked = Some((k.id.clone(), c));
                            self.say(format!("{} on {}: i settings, delete removes it", k.clips[c].name, k.id.to_uppercase()));
                            if settings {
                                return self.start_inspect();
                            }
                        }
                    }
                }
                self.drag = Some(Drag::Range(f));
            }
            (View::Cut, MouseEventKind::Drag(MouseButton::Left)) => {
                let f = self.frame_at_col(m.column);
                match self.drag {
                    Some(Drag::Range(a)) if a != f => {
                        let f = self.snapped(f);
                        self.mark = (Some(a.min(f)), Some(a.max(f) + 1));
                        self.frame = f;
                    }
                    Some(Drag::Roll { from, .. }) => {
                        if let Some(Edit::Trim { frames, .. }) = self.edit {
                            self.nudge(self.snapped(f) - from - frames);
                        }
                    }
                    Some(Drag::Clip { index, col, moving }) => {
                        let moving = moving || col != m.column;
                        self.drag = Some(Drag::Clip { index, col, moving });
                    }
                    Some(Drag::Asset { row, .. }) => self.drag = Some(Drag::Asset { row, moving: true }),
                    Some(Drag::Words { grab }) => self.drag_words(grab, m.column, m.row),
                    _ => {}
                }
            }
            (View::Cut, MouseEventKind::Up(_)) => match self.drag.take() {
                Some(Drag::Roll { .. }) => self.keep_edit(),
                Some(Drag::Words { .. }) => self.drop_words(),
                Some(Drag::Clip { index, moving: true, .. }) => {
                    let to = self.drop_index(m.column);
                    let to = if to > index { to - 1 } else { to };
                    if to != index {
                        self.drop_clip(index, to);
                    }
                }
                // A click on a library item (no drag) plays it in the picture; the cut is untouched.
                Some(Drag::Asset { row, moving: false }) => {
                    if let Some((id, _)) = self.lib_rows.get(row).cloned() {
                        self.start_lib(&id, true);
                    }
                }
                Some(Drag::Asset { row, moving: true }) => {
                    let (top, bottom, x0, w, _, _) = self.lane;
                    if let Some((id, _)) = self.lib_rows.get(row).cloned() {
                        if m.column >= x0 && m.column < x0 + w && m.row >= top.saturating_sub(1) && m.row <= bottom {
                            let f = self.frame_at_col(m.column);
                            let main = self.t.as_ref().and_then(|t| t.tracks.iter().position(|k| k.kind == "video"));
                            let on_main = self.lanes.iter().any(|(i, y, r)| Some(*i) == main && m.row >= *y && m.row < y + r);
                            let above = self.lanes.iter().find(|(i, _, _)| Some(*i) == main).is_some_and(|(_, y, _)| m.row < *y);
                            self.use_asset(&id, if on_main { Land::Timeline(f) } else if above { Land::Top(f) } else { Land::Top(f) });
                        }
                    }
                }
                _ => {}
            },
            (View::Cut, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) if self.air.running() => self.air_hold(),
            (View::Cut | View::Compare, MouseEventKind::ScrollUp) => self.seek(self.frame - 1),
            (View::Cut | View::Compare, MouseEventKind::ScrollDown) => self.seek(self.frame + 1),
            (View::Board, _) => self.mouse_board(m),
            (View::Export, _) => self.mouse_export(m),
            _ => {}
        }
    }

    // ───────────────────────── drawing ─────────────────────────

    /// Cells available to the main picture in the cut view.
    fn preview_rect(&self) -> Rect {
        self.preview_parts().0
    }

    /// The picture's area, and the rows under it that the big play, pause and stop buttons take
    /// (none when the picture would be left too small, or the pane is wide, or it is full screen).
    fn preview_parts(&self) -> (Rect, u16) {
        let (c, r) = (self.g.cols, self.g.rows);
        if self.is_full() {
            return (Rect { x: 0, y: 0, w: c, h: r.saturating_sub(1).max(3) }, 0);
        }
        let side = if c >= 90 { (c / 3).clamp(30, 52) } else { 0 };
        let lanes: u16 = self.t.as_ref().map(|t| self.lane_rows(t).iter().map(|l| l.1).sum::<u16>() + u16::from(!t.texts.is_empty()) + sound_rows(t, r, self.sound_lane)).unwrap_or(7);
        let band = self.job_band();
        let free = r.saturating_sub(8 + self.tag_rows() + lanes + band + self.narrow_lib_rows() + self.inspect_rows());
        let big = transport::rows(c, free);
        (Rect { x: 1, y: 2 + band, w: c.saturating_sub(side + 3).max(10), h: free.saturating_sub(big + self.note_rows()).max(3) }, big)
    }

    /// Rows no picture of this shape can fill at the pane's width.
    fn spare_rows(&self, t: &Timeline, plan: &[(usize, u16)]) -> u16 {
        let (c, r) = (self.g.cols, self.g.rows);
        let side = if c >= 90 { (c / 3).clamp(30, 52) } else { 0 };
        let lanes = plan.iter().map(|l| l.1).sum::<u16>() + u16::from(!t.texts.is_empty()) + sound_rows(t, r, self.sound_lane);
        let free = r.saturating_sub(8 + self.tag_rows() + lanes + self.job_band() + self.narrow_lib_rows() + self.inspect_rows());
        let wide = c.saturating_sub(side + 3).max(10) as f64 * self.g.cw as f64;
        let picture = (wide * t.sequence.height as f64 / t.sequence.width.max(1) as f64 / self.g.ch.max(1) as f64).ceil() as u16;
        free.saturating_sub(transport::rows(c, free) + picture + 1)
    }

    /// Open notes, the instant checks and the agent's last word.
    fn text_notes(&self, c: &mut Canvas, t: &Timeline, a: Rect) {
        let (nx, nw, base) = (a.x, a.w, a.y + a.h);
        c.text(nx, a.y, nw, "Notes", S::Bold);
        let ft = t.frame_ticks();
        let open: Vec<_> = t.notes.iter().filter(|n| n.state == "open").collect();
        if open.is_empty() && a.h > 8 {
            c.text(nx, a.y + 2, nw, "Pause on a moment and press n.", S::Dim);
        }
        let mut y = a.y + 2;
        let talk = if self.said.is_empty() { 0 } else { 6 };
        let mut checks = crate::critic::check(t);
        checks.extend(self.hear.hints(t));
        checks.sort_by_key(|h| (!h.warn, h.frame));
        let reserve = talk + checks.len().min(3) as u16 * 2 + if checks.is_empty() { 0 } else { 2 };
        for n in open.iter().rev() {
            if y + 2 >= base.saturating_sub(reserve) {
                break;
            }
            let from = n.start_ticks / ft;
            let when = match n.end_ticks {
                Some(e) => format!("F{from} to F{} · {}", e / ft, n.clip_name),
                None => format!("F{from} · {}", n.clip_name),
            };
            let here = self.frame >= from && self.frame < n.end_ticks.map(|e| e / ft).unwrap_or(from + 1);
            c.text(nx, y, nw, &format!("◆ {when}"), if here { S::Hot } else { S::Dim });
            y += 1;
            for line in onair::lines(&n.body, nw.max(8) as usize - 2).iter().take(3) {
                if y < base {
                    c.text(nx + 2, y, nw - 2, line, S::Plain);
                    y += 1;
                }
            }
            y += 1;
        }
        // Nothing written yet: the keys used most stand there instead of nothing.
        if open.is_empty() && checks.is_empty() && self.said.is_empty() && a.h >= 13 {
            for (i, (k, what)) in [("space", "play, pause"), ("← →", "one frame; with shift, the next cut"), ("C", "cut here"), ("t", "trim; t again for roll, slip, slide"), ("i", "speed, colour, size, sound"), ("l", "library"), ("u", "undo"), ("?", "every key")].iter().enumerate() {
                c.text(nx, a.y + 4 + i as u16, 6, k, S::Accent);
                c.text(nx + 7, a.y + 4 + i as u16, nw.saturating_sub(7), what, S::Dim);
            }
        }
        // Beside the picture the checks sit at the foot; under it they follow the notes.
        let mut y = if self.g.cols < 90 { y + if open.is_empty() && a.h > 8 { 2 } else { 0 } } else { base.saturating_sub(reserve).max(y) };
        let per = nw.max(10) as usize - 2;
        let mut block = |c: &mut Canvas, rows: &[String], s: S, max: usize| {
            for line in rows.iter().take(max) {
                if y < base {
                    c.text(nx, y, nw, line, s);
                    y += 1;
                }
            }
        };
        if !checks.is_empty() {
            block(c, &[format!("Instant checks · {}", checks.len())], S::Bold, 1);
            for h in checks.iter().take(3) {
                block(c, &onair::lines(&format!("F{} {}", h.frame, h.text), per), if h.warn { S::Warn } else { S::Dim }, 2);
            }
        }
        if let Some((_, text)) = self.said.last() {
            block(c, &[" Agent ".into()], S::AccentFill, 1);
            block(c, &onair::lines(text, per), S::Accent, 4);
        }
    }

    /// What is still spare in a tall narrow pane holds the notes and checks a wide pane has beside the picture.
    fn note_rows(&self) -> u16 {
        let Some(t) = &self.t else { return 0 };
        if self.g.cols >= 90 || self.g.rows < 38 || self.is_full() {
            return 0;
        }
        match self.spare_rows(t, &self.lane_rows(t)) {
            n if n < 5 => 0,
            n => n,
        }
    }

    /// The lanes, taller when the pane has rows the picture cannot use: a wide picture in a tall pane would
    /// otherwise stand between two black bands.
    fn lane_rows(&self, t: &Timeline) -> Vec<(usize, u16)> {
        let r = self.g.rows;
        let mut plan = lane_plan(t, r);
        if r < 38 || self.is_full() {
            return plan;
        }
        let mut spare = self.spare_rows(t, &plan);
        let main = t.tracks.iter().position(|k| k.kind == "video");
        let sound = t.tracks.iter().position(|k| k.kind != "video");
        for (which, most) in [(main, 5), (sound, 4), (main, 3)] {
            if let Some(l) = plan.iter_mut().find(|l| Some(l.0) == which) {
                let more = spare.min(most);
                l.1 += more;
                spare -= more;
            }
        }
        plan
    }

    fn picture_size(&self, area: Rect, t: &Timeline) -> (u32, u32) {
        self.size_for(area, t.sequence.width, t.sequence.height)
    }

    fn picture(&mut self, slot: u32, area: Rect, t: &Timeline, f: i64) -> Result<()> {
        let Some(p) = self.p.clone() else { return Ok(()) };
        self.picture_in(slot, area, &p, t, f)
    }

    /// A frame of any project's cut, decoded off the drawing thread when it is not cached.
    fn picture_in(&mut self, slot: u32, area: Rect, p: &Project, t: &Timeline, f: i64) -> Result<()> {
        let (w, h) = self.picture_size(area, t);
        let at = fit(self.g, area, w, h);
        if self.pics.covered(at) {
            return Ok(self.pics.hide(&mut self.out, slot)?);
        }
        let c = t.clip_at(f).map(|i| t.video().unwrap().clips[i].clone());
        let mine = p.dir.display().to_string();
        let key = format!("{mine}|{:?}{w}x{h}", c.map(|c| (c.source_in_ticks + c.source_at(f * t.frame_ticks() - c.at_ticks), c.asset_id)));
        if self.pics.has(slot, &key) {
            self.pics.show(&mut self.out, slot, &key, at, 0, || None)?;
            return Ok(());
        }
        // A finished decode is shown even if the playhead has moved on since: better than standing still.
        match self.frames.take(slot) {
            Some((k, Ok(img))) if k.starts_with(&format!("{mine}|")) => {
                self.pics.show(&mut self.out, slot, &k, at, 0, || Some(img))?;
                if k == key {
                    return Ok(());
                }
            }
            Some((k, Err(e))) if k == key => {
                self.bad_frame = k;
                self.fail(e);
            }
            _ => {}
        }
        if self.bad_frame == key {
            self.pics.hide(&mut self.out, slot)?;
        } else if let Some(img) = media::cut_frame_ready(p, t, f, w, h) {
            self.pics.show(&mut self.out, slot, &key, at, 0, || Some(img))?;
        } else {
            self.frames.want(slot, frames::Want { key, p: p.clone(), t: t.clone(), frame: f, w, h });
        }
        Ok(())
    }

    fn draw(&mut self) -> Result<()> {
        write!(self.out, "\x1b[?2026h")?;
        self.draw_text()?;
        let mut live = vec![];
        if !self.help {
            match self.view {
                View::Gallery => self.draw_gallery_hero(&mut live)?,
                View::Cut => {
                    if let Some(t) = self.shown() {
                        // A newcomer lands over the picture, which stays where it is.
                        live.push(SLOT_MAIN);
                        if self.lib.is_some() {
                            self.draw_lib_picture(&mut live)?;
                        } else if self.air.on() && t.frames() == 0 {
                            self.draw_waiting(&t, &mut live)?;
                        } else if self.player.is_none() {
                            let r = self.preview_rect();
                            self.live_picture(r, &t, self.frame)?;
                        }
                        if self.player.is_none() && self.lib.is_none() && self.input.is_none() {
                            self.draw_words(&t, &mut live)?;
                        } else {
                            self.word_boxes.clear();
                        }
                        if (self.input.is_none() || self.note_beside().is_some()) && !self.is_full() {
                            self.draw_strip(&t, &mut live)?;
                            self.draw_waves(&t, &mut live)?;
                            self.draw_forming(&mut live)?;
                            self.draw_tag(&t, &mut live)?;
                            self.draw_head(&mut live)?;
                            if self.lib_visible() && self.g.cols >= 90 && !matches!(self.edit, Some(Edit::Inspect(_) | Edit::Scene(_))) {
                                self.draw_library_pictures(&mut live)?;
                            }
                            self.draw_job(&t, &mut live)?;
                            self.draw_movers(&mut live)?;
                            self.draw_ghost(&t, &mut live)?;
                        }
                        if !self.is_full() {
                            self.draw_fly(&t, &mut live)?;
                        }
                    }
                }
                View::Compare => self.draw_compare_pictures(&mut live)?,
                View::Board => {}
                View::Export => {}
                View::Pipeline => self.draw_pipeline_pictures(&mut live)?,
                View::Activity => {}
                View::Model => self.draw_model(&mut live)?,
            }
        }
        self.pics.keep_only(&mut self.out, &live)?;
        write!(self.out, "\x1b[?2026l")?;
        self.out.flush()?;
        self.air_drawn();
        Ok(())
    }

    fn draw_text(&mut self) -> Result<()> {
        self.note_modes();
        let c = self.text_all();
        c.flush(&mut self.out, self.prev.as_ref())?;
        self.prev = Some(c);
        Ok(())
    }

    /// Every cell of the screen as it stands now.
    fn text_all(&mut self) -> Canvas {
        let (w, h) = (self.g.cols, self.g.rows);
        let mut c = Canvas::new(w, h);
        (c.look, c.depth) = (self.look, self.depth);
        // Only what this draw puts on screen can be pressed: not the buttons under the help, or in another view.
        self.transport.clear();
        self.air.loss_warning_drawn = false;
        if w < 56 || h < 20 {
            c.text(1, 1, w, "Make the pane at least 56 x 20", S::Warn);
            if let Some(t) = &self.t {
                c.text(1, 3, w, &format!("{} {}", t.name, t.timecode(self.frame)), S::Plain);
            }
        } else if self.help {
            self.text_help(&mut c);
        } else {
            match self.view {
                View::Gallery => self.text_gallery(&mut c),
                View::Cut => self.text_cut(&mut c),
                View::Compare => self.text_compare(&mut c),
                View::Board => self.text_board(&mut c),
                View::Export => self.text_export(&mut c),
                View::Pipeline => self.text_pipeline(&mut c),
                View::Activity => self.text_activity(&mut c),
                View::Model => self.text_model(&mut c),
            }
        }
        if let Some(i) = &self.input {
            self.text_input(&mut c, i);
        }
        if !self.help {
            self.text_strip(&mut c);
        }
        if let (Some(n), View::Cut, false) = (self.pics.notice, self.view, self.help) {
            // Text only: the empty picture box says why, and how to change it.
            let r = self.preview_rect();
            c.text(r.x + 1, r.y + r.h / 2, r.w.saturating_sub(2), n, S::Dim);
        }
        // Messages borrow the line above the strip for a few seconds; the send button stays.
        if !self.msg.0.is_empty() && !self.is_full() {
            // Under the keys there is no button and the last line is free; the one above it is theirs.
            let button = self.view == View::Cut && !self.help;
            let y = if self.view == View::Model || self.help { h - 1 } else { h - 2 };
            let calm = self.calm();
            let long = self.msg.0.chars().count();
            // One that does not fit beside the button takes the whole line for its few seconds, and one that does not
            // fit there either starts on the line above.
            let x = if button && long + 24 <= w as usize { 22 } else if button { 0 } else { 1 };
            let room = w.saturating_sub(x + 2) as usize;
            let mut said = self.msg.0.clone();
            if button && long > room && self.edit.is_none() && self.pending.is_empty() {
                let cut = said.char_indices().take(room).filter(|(_, c)| *c == ' ').last().map_or(0, |(i, _)| i);
                let rest = said.split_off(cut);
                c.fill(Rect { x, y: y - 1, w: w.saturating_sub(x), h: 1 }, S::Plain);
                c.text(x + 1, y - 1, room as u16, &said, if self.msg.1 { S::Warn } else { S::Accent });
                said = rest.trim_start().into();
            }
            c.fill(Rect { x, y, w: w.saturating_sub(x), h: 1 }, if calm { S::Ground } else { S::Plain });
            let style = match (self.msg.1, calm) {
                (true, true) => S::Fault,
                (false, true) => S::Ink,
                (true, false) => S::Warn,
                (false, false) => S::Accent,
            };
            c.text(x + 1, y, w.saturating_sub(x + 2), &said, style);
        } else if !self.msg.0.is_empty() {
            // Full screen: the message goes to the right of the three buttons, never over them, and in a
            // narrow pane the way back ("z back", 7 cells at the right end) stays readable.
            let x = 2 + transport::CHIPS_W;
            let end = if w < 110 { w.saturating_sub(8) } else { w.saturating_sub(1) };
            let span = end.saturating_sub(x);
            c.fill(Rect { x, y: h - 1, w: span, h: 1 }, S::Plain);
            c.text(x, h - 1, span, &self.msg.0, if self.msg.1 { S::Warn } else { S::Accent });
        }
        self.text_overlays(&mut c);
        c
    }

    /// The keys as lines for a pane of this size, how wide a column of them is, and how many lines are in one.
    fn keys_flow(&self, w: u16, h: u16) -> (Vec<(&'static str, String)>, u16, usize) {
        let fcp = self.keys == keys::Layout::Fcp;
        let mut rows = Vec::from([
            ("space", "play or pause"), ("▶ ▮▮ ■", "play, pause, stop: back to where play began"), ("z", "full screen picture (tap plays); z or esc back"), (",", "settings: send mode, render popups, film-safe, keys, and the look (lime or platinum)"), ("R", "the last four renders"), ("h g p", "tabs: Activity, Gallery, Renders; esc comes back"), ("U", "undo everything the agent changed in its last turn"), if fcp { ("← →", "one frame; with shift ten; ↑ ↓ previous or next cut") } else { ("← →", "one frame; with shift the previous or next cut") }, ("[ ]", "mark a range"), ("n", "pin a note (paused second, or the range)"),
            if fcp { ("ctrl-t", "text on the picture: type or edit; alt-t another one") } else { ("w W", "text on the picture: type or edit, another one") }, ("C", "cut the clip at the playhead"), ("{ }", "throw away this clip before / after the playhead"), (if fcp { "enter I" } else { "i" }, "settings: speed, colour, sound, size, moves"), ("M ; '", "marker here (again: name), before, after"), ("N", "snapping on or off"), ("u Y", "undo, redo; both outlive closing tcpro"), ("ctrl-s", "a film made of code (Hyperframes, Remotion): save the cut into its source; enter opens a scene's words, media and times; ctrl-r reads the source again"), ("t", "trim the nearest cut; t again: next tool; type +5 or -12 then enter; / plays around the cut"), ("s", "try other takes of this shot"), ("< >", "move this clip earlier or later"),
            if fcp { ("c", "pick the clip under the playhead: overlay, then main, then its sound, then none") } else { ("c", "compare with a proposal, the version you approved, or the one before") }, if fcp { ("v", "compare with a proposal, the version you approved, or the one before") } else { ("v", "also compares") }, ("V", "approve this version: v and tcpro changed tell what changed since"), ("b", "board"), if fcp { ("E", "export to other editors") } else { ("e", "export to other editors") }, ("m", "feedback: countdown, hold, or at once"),
            ("a", "send to agent now: releases and nudges its pane"), ("drop", if fcp { "drop a file in; D picks where it lands" } else { "drop a file in; d picks where it lands" }), (if fcp { "L p" } else { "l p" }, "library, pipeline"), ("ctrl-f", "library: find as you type (esc clears); f favourite, Delete rejects and hides, H shows rejects; kept per project"), ("click", "library item: click plays it in the picture without cutting it in; space plays or pauses; esc or a click on the timeline goes back to the cut"), (if fcp { "A" } else { "k" }, "the Audio lane under the timeline: show or hide"),
            ("del", "remove the clip; the gap closes"), ("T F f", "transition, frame shape, fit or fill"), ("P", "light copies: auto, all, off"),
            (if fcp { "S X" } else { "S x" }, "send now, or cancel the countdown"), ("r", "resolve the nearest note"), ("B", "open this shot in Blockout; new exports land as takes"), ("+ -", "zoom the timeline"), if fcp { ("g ctrl-q", "gallery, quit (ctrl-c quits too)") } else { ("g q", "gallery, quit") },
        ]);
        if self.keys == keys::Layout::Fcp {
            // Final Cut's keys replace the ones they share a letter with.
            rows.insert(0, ("FCP keys", "Final Cut's own. Settings (,) 4 brings back the 0.8 keys. j k l play back, stop, forward (again for 2x, 4x, 8x); i o mark the range, x marks the clip, / plays it, ctrl-l loops, delete takes it out, esc clears it; shift-left and shift-right move 10 frames (10 frames of the item when one is in front); ctrl-p goes to a time; Z fits the cut; A audio lane; L library; w e d q put the chosen library item (its marked range, or all of it) into the cut: insert at the playhead, add to the end, overwrite at the playhead, connect on top; enter or I clip settings; X cancels the countdown; esc never opens the gallery (g does)"));
        }
        if self.air.on() {
            rows.insert(0, ("TASTE", "when a session ends, or you leave it, what your notes, rejects, take-backs and trims said is kept in a few lines, and your next session starts from them; settings (,) 6 shows them, takes a wrong one out, or switches it off"));
            rows.insert(0, ("LIVE", "space stops the agent and the picture, space again: both go on; n a note on this frame, settled first when you play (dictated words make one by themselves); X shows its move on the picked clip or the clip under the playhead (c picks another lane), Enter throws out that one move and keeps every later one, and what is connected to a clip that goes, goes with it; U takes back its last move; what you cut by hand carries ☺ and is locked against it; ctrl-e ends the session, the cut stays"));
        }
        let flow = |room: usize| -> Vec<(&'static str, String)> {
            let mut out = vec![];
            for (k, v) in rows.iter() {
                let (mut key, mut line) = (*k, String::new());
                for word in v.split_whitespace() {
                    if !line.is_empty() && line.chars().count() + word.chars().count() + 1 > room {
                        out.push((std::mem::take(&mut key), std::mem::take(&mut line)));
                    }
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line += word;
                }
                out.push((key, line));
            }
            out
        };
        // One column where it fits, else two. The last row stays free: a message is shown there.
        let (tall, room) = (h.saturating_sub(4).max(1) as usize, w.saturating_sub(12).max(10) as usize);
        let lines = flow(room);
        if lines.len() > tall && w >= 100 { (flow(w as usize / 2 - 13), w / 2, tall) } else { (lines, w, tall) }
    }

    /// How many pages the keys take in this pane: what two columns do not hold comes on the next one.
    fn help_pages(&self) -> usize {
        if self.help_rows().is_some() {
            return 1;
        }
        let (lines, side, tall) = self.keys_flow(self.g.cols, self.g.rows);
        lines.len().div_ceil(tall * (self.g.cols / side.max(1)).max(1) as usize).max(1)
    }

    fn text_help(&self, c: &mut Canvas) {
        if let Some((name, rows)) = self.help_rows() {
            c.text(2, 1, c.w, &format!("tcpro · {name} keys"), S::Bold);
            for (i, (k, v)) in rows.iter().enumerate() {
                c.text(2, 3 + i as u16, 14, k, S::Accent);
                c.text(17, 3 + i as u16, c.w.saturating_sub(18), v, S::Plain);
            }
            c.text(2, 4 + rows.len() as u16, c.w, "any key closes", S::Dim);
            return;
        }
        let (lines, side, tall) = self.keys_flow(c.w, c.h);
        let a_page = tall * (c.w / side.max(1)).max(1) as usize;
        let pages = lines.len().div_ceil(a_page).max(1);
        let page = self.help_page.min(pages - 1);
        c.text(2, 1, c.w, "tcpro keys", S::Bold);
        if pages > 1 {
            c.text(13, 1, c.w.saturating_sub(14), &format!("{} of {pages} · {}", page + 1, if page + 1 < pages { "? next page · any other key closes" } else { "any key closes" }), S::Dim);
        }
        for (i, (k, line)) in lines.iter().skip(page * a_page).take(a_page).enumerate() {
            let (x, y) = (side * (i / tall) as u16, 3 + (i % tall) as u16);
            c.text(2 + x, y, 9, k, S::Accent);
            c.text(11 + x, y, side.saturating_sub(12), line, S::Plain);
        }
    }

    /// First frame shown and number of frames across the timeline.
    fn window(&self, t: &Timeline) -> (i64, i64) {
        let n = (t.frames() + if self.view == View::Cut { self.forming.room() } else { 0 }).max(if self.view == View::Cut { self.air.room() } else { 0 }).max(1);
        let span = (n / self.zoom as i64).max(12).min(n);
        ((self.frame - span / 2).clamp(0, n - span), span)
    }

    fn text_cut(&mut self, c: &mut Canvas) {
        let Some(t) = self.shown() else { return };
        let (w, h) = (c.w, c.h);
        if self.is_full() {
            // Nothing but the picture and one line; no timeline to click.
            self.lane = (0, 0, 0, 0, 0, 1);
            self.strip.clear();
            self.waves.clear();
            self.lanes.clear();
            self.word_row = (0, vec![]);
            // The same answer the buttons give, a library item playing included.
            let playing = if self.preparing.is_some() { "Preparing preview" } else if self.is_playing() { "Playing" } else { "Paused" };
            // The buttons first, then the words. In a narrow pane the way out stays at the right end
            // and the time gives way, so it is never the part that is cut off.
            let x = self.text_chips(c, 1, h - 1, t.frames()) + 1;
            if w >= 110 {
                c.text(x, h - 1, w.saturating_sub(x + 1), &format!("{}  F{}  {playing} · space plays · arrows step · z back to the timeline", t.timecode(self.frame), self.frame), S::Dim);
            } else {
                c.text(x, h - 1, w.saturating_sub(x + 9), &format!("{}  {playing}", t.timecode(self.frame)), S::Dim);
                c.text(w.saturating_sub(7), h - 1, 6, "z back", S::Dim);
            }
            return;
        }
        let mark = c.text(1, 0, 5, "tcpro", S::Accent) + 1;
        let x = c.text(mark, 0, w / 2, &t.name, S::Bold);
        let end = match self.lib_line() {
            Some((name, _)) => c.text(x + 1, 0, w.saturating_sub(x + 2), &format!("Library: {name}"), S::Accent),
            None => match self.film_state() {
                Some(s) => c.text(x + 1, 0, 44, &format!("{} · {s}", t.revision_id), if self.code.unsaved { S::Hot } else { S::Dim }),
                None => c.text(x + 1, 0, 30, &format!("{} · current", t.revision_id), S::Dim),
            },
        };
        let tabs = if self.keys == keys::Layout::Fcp { "v compare   b board   E export   g gallery" } else { "c compare   b board   e export   g gallery" };
        // As many as fit beside the name; the keys work all the same.
        let mut tabs = tabs;
        while !tabs.is_empty() && end as usize + 3 + tabs.len() + 1 > w as usize {
            tabs = tabs.rsplit_once("   ").map_or("", |x| x.0);
        }
        c.text(w.saturating_sub(tabs.len() as u16 + 1), 0, tabs.len() as u16, tabs, S::Dim);
        // Big play, pause and stop under the picture in a tall narrow pane; small ones on the time row elsewhere.
        let (pr, big) = self.preview_parts();
        let strip_rows = self.narrow_lib_rows();
        let set_rows = self.inspect_rows() + self.scene_rows();
        let note_rows = self.note_rows();
        let base = pr.y + pr.h + big + strip_rows + set_rows + note_rows;
        self.text_job(c);
        self.text_waiting(c, &t, pr);
        if big > 0 {
            let block = self.transport_block(pr, &t, w.saturating_sub(2));
            self.text_transport(c, block, t.frames());
        }
        if strip_rows > 0 {
            self.text_library_narrow(c, Rect { x: 1, y: pr.y + pr.h + big, w: w.saturating_sub(2), h: strip_rows });
        }
        if set_rows > 0 {
            let at = Rect { x: 1, y: pr.y + pr.h + big + strip_rows, w: w.saturating_sub(2), h: set_rows };
            self.text_inspect(c, at);
            self.text_scene(c, at);
        }
        // Notes beside the picture.
        if w >= 90 && matches!(self.edit, Some(Edit::Inspect(_) | Edit::Scene(_))) {
            let nx = pr.x + pr.w + 1;
            let at = Rect { x: nx, y: pr.y, w: w - nx - 1, h: base.saturating_sub(pr.y) };
            self.text_inspect(c, at);
            self.text_scene(c, at);
        } else if w >= 90 && self.lib_visible() {
            let nx = pr.x + pr.w + 1;
            self.text_library(c, Rect { x: nx, y: pr.y, w: w - nx - 1, h: base.saturating_sub(pr.y) });
        } else if w >= 90 && self.air.on() {
            let nx = pr.x + pr.w + 1;
            self.text_air(c, &t, Rect { x: nx, y: pr.y, w: w - nx - 1, h: base.saturating_sub(pr.y) });
        } else if w >= 90 {
            let nx = pr.x + pr.w + 1;
            self.text_notes(c, &t, Rect { x: nx, y: pr.y, w: w - nx - 1, h: base.saturating_sub(pr.y) });
        } else if note_rows > 0 {
            self.text_notes(c, &t, Rect { x: 1, y: base - note_rows + 1, w: w.saturating_sub(2), h: note_rows - 1 });
        }
        // Time and caption, after the small buttons where there are no big ones.
        let lead = if big == 0 { 1 + transport::CHIPS_W + 2 } else { 1 };
        let playing = if self.preparing.is_some() { "Preparing preview".to_string() } else if self.player.is_some() || self.back.is_some() { keys::rate_name(self.speed) } else { "Paused".to_string() };
        let x = c.text(lead, base, 40, &format!("{}  F{:<5}", t.timecode(self.frame), self.frame), S::Bold);
        let mut x = c.text(x + 1, base, 24, &playing, S::Dim);
        if let Some(n) = self.current_clip().and_then(|i| t.video()?.clips.get(i)).and_then(|k| self.film_note(&k.asset_id)) {
            x = c.text(x + 2, base, 32, &n, S::Warn);
        }
        let ft = t.frame_ticks();
        // The playhead's handle hides the marker it stands on, so the marker is named here.
        if let Some(m) = t.markers.iter().find(|m| m.at_ticks / ft == self.frame) {
            x = c.text(x + 2, base, 24, &format!("▼ {}", if m.text.is_empty() { "marker" } else { &m.text }), S::Accent);
        }
        let now = self.frame * ft;
        if let Some(cap) = t.captions.iter().find(|k| now >= k.at_ticks && now < k.at_ticks + k.duration_ticks) {
            let who = if canvas::film() { "Voice" } else { cap.speaker.as_str() };
            c.text(x + 3, base, w.saturating_sub(x + 4), &format!("{who}: {}", cap.text), S::Plain);
        }
        // The shot under the playhead (or picked) in full, so narrow clips lose nothing.
        if let Some(k) = self.current_clip().and_then(|i| t.video()?.clips.get(i)) {
            let takes = if k.takes.is_empty() { String::new() } else { format!(" · {} takes", k.takes.len() + 1) };
            let info = format!("{} · {:.1}s{takes}", strip::pretty(&k.name), k.duration_ticks as f64 / crate::model::TICKS as f64);
            let n = info.chars().count() as u16;
            let said = t.captions.iter().find(|k| now >= k.at_ticks && now < k.at_ticks + k.duration_ticks).map(|k| k.speaker.chars().count() + k.text.chars().count() + 2).unwrap_or(0) as u16;
            if x + 3 + said + 2 + n < w {
                c.text(w - n - 1, base, n, &info, S::Dim);
            }
        }
        // A library item in the picture says so where the playhead's time usually is.
        if let Some((name, line)) = self.lib_line() {
            c.fill(Rect { x: 0, y: base, w, h: 1 }, S::Plain);
            let x = c.text(lead, base, w.saturating_sub(lead + 1), &format!("Library: {name}"), S::Accent);
            c.text(x + 2, base, w.saturating_sub(x + 3), &line, S::Dim);
        }
        if big == 0 {
            self.text_chips(c, 1, base, t.frames());
        }
        // Timeline.
        let (first, span) = self.window(&t);
        let (x0, tw) = (6u16, w - 7);
        let col = |f: i64| -> i64 { (f - first) * tw as i64 / span };
        let clamp = |v: i64| v.clamp(0, tw as i64) as u16;
        let ruler = base + 1 + self.tag_rows();
        self.text_tag(c, base + 1);
        let fps = t.fps().round() as i64;
        let every = [1, 2, 5, 10, 30, 60].into_iter().find(|s| *s * fps * tw as i64 / span >= 8).unwrap_or(120);
        // Ticks between the labels, as many as have room to stand apart.
        let parts = [10, 5, 4, 2].into_iter().find(|n| every * fps % n == 0 && every * fps * tw as i64 / span / n >= 2).unwrap_or(1);
        let step = every * fps / parts;
        let mut f = first / step * step;
        while f <= first + span {
            if f >= first && col(f) < tw as i64 {
                c.set(x0 + clamp(col(f)), ruler, if f % (every * fps) == 0 { '│' } else { '·' }, S::Tick);
            }
            f += step;
        }
        let mut s = first / (every * fps) * every;
        while s * fps <= first + span {
            let (x, label) = (x0 + clamp(col(s * fps)) + 1, format!("{}:{:02}", s / 60, s % 60));
            // A label that would run off the edge is left out, never clipped.
            // So is one the playhead's handle would sit on.
            let handle = (x0 + clamp(col(self.frame))) as usize;
            let under = handle + 1 >= x as usize && handle <= x as usize + label.len();
            if s * fps >= first && !under && x as usize + label.len() <= (x0 + tw) as usize {
                c.text(x, ruler, 6, &label, S::Dim);
            }
            s += every;
        }
        for m in &t.markers {
            let f = m.at_ticks / ft;
            if f >= first && col(f) < tw as i64 {
                c.set(x0 + clamp(col(f)), ruler, '▼', S::Accent);
            }
        }
        let mut y = ruler + 1;
        let mut film = Vec::new();
        let mut waves = Vec::new();
        let mut lanes = Vec::new();
        let main = t.tracks.iter().position(|k| k.kind == "video");
        self.word_row = (0, vec![]);
        if !t.texts.is_empty() {
            c.fill(Rect { x: 0, y, w: x0 - 1, h: 1 }, S::Track);
            c.text(1, y, 4, "Text", S::Track);
            c.fill(Rect { x: x0, y, w: tw, h: 1 }, S::Bed);
            self.word_row.0 = y;
            for k in &t.texts {
                let (a, b) = (clamp(col(k.at_ticks / ft)), clamp(col((k.at_ticks + k.duration_ticks) / ft)));
                if b <= a {
                    continue;
                }
                let style = if self.picked_text.as_ref() == Some(&k.id) { S::Picked } else { S::Voice(2) };
                c.fill(Rect { x: x0 + a, y, w: b - a, h: 1 }, style);
                c.text(x0 + a, y, b - a, &strip::shorten(&k.text, (b - a) as usize), style);
                self.word_row.1.push((k.id.clone(), x0 + a, x0 + b));
            }
            y += 1;
        }
        for (index, rows) in self.lane_rows(&t) {
            let tr = &t.tracks[index];
            let video = tr.kind == "video";
            let primary = Some(index) == main;
            if y + rows + 3 >= h {
                break;
            }
            let head = if primary { S::TrackMain } else { S::Track };
            c.fill(Rect { x: 0, y, w: x0 - 1, h: rows }, head);
            let id_row = y + rows.saturating_sub(if rows >= 3 { 2 } else { 1 }) / if rows >= 3 { 2 } else { 1 };
            c.text(1, id_row, 3, &tr.id.to_uppercase(), head);
            if rows >= 3 {
                let role = match (video, primary, tr.role.as_str()) {
                    (true, true, _) => "Main",
                    (true, false, _) => "Over",
                    (false, _, "dialogue") => "Talk",
                    (false, _, "music") => "Music",
                    _ => "Sound",
                };
                // A five letter name needs the column at the edge too.
                let x = if role.len() > x0 as usize - 2 { 0 } else { 1 };
                c.text(x, id_row + 1, x0 - 1 - x, role, S::Track);
            }
            if tr.locked {
                c.text(x0 - 2, id_row, 1, "L", S::Warn);
            }
            c.fill(Rect { x: x0, y, w: tw, h: rows }, S::Bed);
            lanes.push((index, y, rows));
            // Rows given to pictures, and the row that carries the name.
            let pictures = if primary { if rows >= 3 { rows - 1 } else { 0 } } else if !video { if rows >= 2 { rows - 1 } else { 1 } } else { 0 };
            let named = !(!video && rows == 1);
            let label_row = if primary { y + rows - 1 } else { y };
            if !video {
                waves.push((index, Rect { x: x0, y: y + rows - pictures, w: tw, h: pictures }, false));
            }
            for (i, k) in tr.clips.iter().enumerate() {
                let (at, dur) = self.drawn_at(&k.id, k.at_ticks, k.duration_ticks);
                let (a, b) = (clamp(col(at / ft)), clamp(col((at + dur) / ft)));
                if b <= a {
                    continue;
                }
                let on = primary && now >= k.at_ticks && now < k.at_ticks + k.duration_ticks && !self.pick_off_main();
                let flying = video && (self.fly.as_ref().is_some_and(|f| f.clips.contains(&k.id)) || self.movers.iter().any(|m| m.hides(&k.id)));
                let picked = self.picked.as_ref().is_some_and(|(id, n)| id == &tr.id && *n == i);
                let held = primary && matches!(self.drag, Some(Drag::Clip { index, moving: true, .. }) if index == i);
                let said = if !video && tr.role == "dialogue" { strip::line_during(&t.captions, k.at_ticks, k.duration_ticks) } else { None };
                let tone = if tr.role == "dialogue" { strip::tone(&t.captions, said.as_deref()) } else { 3 };
                let kind = if video { if primary { S::Clip } else { S::Over } } else { S::Voice(tone) };
                let style = if flying && self.air.on() { S::Bed } else if flying { S::AccentFill } else if held { S::Bed } else if on || picked { S::Picked } else { kind };
                c.fill(Rect { x: x0 + a, y, w: b - a, h: rows }, style);
                let width = (b - a) as usize;
                // Where its keyframes fall, in cells; the name stops before the first one that leaves it room.
                let marks: Vec<(u16, bool)> = if video && k.fx.keys.len() > 1 {
                    let cell = |q: i64| ((k.at_ticks + q) / ft - first) as f64 * tw as f64 / span as f64;
                    k.fx.keys.iter().filter(|q| (0..=k.duration_ticks).contains(&q.at)).filter(|q| cell(q.at) >= a as f64 - 0.5 && cell(q.at) <= b as f64 + 0.5).map(|q| ((cell(q.at) as u16).clamp(a, b - 1), now == k.at_ticks + q.at)).collect()
                } else {
                    vec![]
                };
                let free = marks.iter().map(|m| (m.0 - a) as usize).find(|n| *n > 5).unwrap_or(width);
                let text = if video && self.undrawn(&k.asset_id) && free > 4 {
                    format!("◌ {}", strip::clip_name(&k.name, 0, free.saturating_sub(3)))
                } else if video {
                    strip::clip_name(&k.name, 0, free.saturating_sub(1))
                } else {
                    // Inside its block: speaker and words, else the speaker whole, else an initial.
                    let said = said.unwrap_or_else(|| strip::pretty(&k.name));
                    match said.split_once(": ").filter(|_| width < 18) {
                        Some((who, _)) if who.chars().count() < width => who.to_string(),
                        Some((who, _)) if width >= 2 => who.chars().take(1).collect(),
                        _ if width >= 8 => strip::shorten(&said, width - 1),
                        _ => String::new(),
                    }
                };
                // One rule: the name, then how long it runs if there is clear space, then how many
                // takes. Everything about the picked shot is on the line above the ruler.
                let mut right = String::new();
                if primary && !text.is_empty() {
                    let [a, b] = k.fx.speed;
                    let speed = if a == b && a == 1.0 { String::new() } else if a == b { format!("{:.0}% ", a * 100.0) } else { format!("{:.0}›{:.0}% ", a * 100.0, b * 100.0) };
                    let long = format!("{speed}{:.1}s", k.duration_ticks as f64 / crate::model::TICKS as f64);
                    let spare = |used: usize| width >= text.chars().count() + used + 3 && width >= 11;
                    if spare(long.len()) {
                        right = long;
                        let takes = format!("×{} ", k.takes.len() + 1);
                        if !k.takes.is_empty() && spare(right.chars().count() + takes.chars().count()) {
                            right.insert_str(0, &takes);
                        }
                    }
                }
                let pad = u16::from(text.chars().count() < width);
                if named {
                    if !text.is_empty() {
                        c.text(x0 + a + pad, label_row, b - a - pad, &text, style);
                    }
                    let n = right.chars().count() as u16;
                    if n > 0 {
                        c.text(x0 + b - n - 1, label_row, n, &right, style);
                    }
                    // A dark gap at each title's left edge, in line with the one in its pictures.
                    if a > 0 && width > 2 && style == kind {
                        let gap = match kind { S::Clip => Some(S::ClipGap), S::Over => Some(S::OverGap), S::Voice(t) if pad == 1 => Some(S::VoiceGap(t)), _ => None };
                        if let Some(g) = gap {
                            c.set(x0 + a, label_row, '▏', g);
                        }
                    }
                }
                if primary && pictures > 0 && !flying && !held {
                    c.fill(Rect { x: x0 + a, y, w: b - a, h: pictures }, S::Plain);
                    let per = tw as f64 / span as f64;
                    let start = (at / ft - first) as f64 * per;
                    film.push(FilmBox { index: i, area: Rect { x: x0 + a, y, w: b - a, h: pictures }, hidden: (a as f64 - start).max(0.0), full: (dur / ft) as f64 * per, ends: (start >= -0.5, start + (dur / ft) as f64 * per <= tw as f64 + 0.5), picked: on || picked });
                }
                // The keyframe under the playhead stands out.
                for (at, here) in marks.iter().filter(|_| named && !flying) {
                    c.set(x0 + at, label_row, '◆', if *here { S::AccentFill } else { style });
                }
                if video && k.transition.is_some() {
                    c.set(x0 + a, label_row, '⋈', S::AccentFill);
                }
                // Cut by hand in a live session: yours, and locked against the agent.
                if self.air.on() && k.hand && named && !flying {
                    c.set(x0 + b - 1, label_row, '☺', S::Brand(4));
                }
            }
            if primary {
                self.lane = (ruler, y, x0, tw, first, span);
                self.text_forming(c, &t, y, pictures, label_row);
            }
            if !video {
                // The waveform picture carries the clip colour itself.
                c.fill(Rect { x: x0, y: y + rows - pictures, w: tw, h: pictures }, S::Plain);
            }
            y += rows;
            // The sound that rides inside the main track's clips, as its own lane right under it.
            let arows = sound_rows(&t, h, self.sound_lane);
            if primary && arows > 0 {
                if y + arows + 3 < h {
                    c.fill(Rect { x: 0, y, w: x0 - 1, h: arows }, S::Track);
                    c.text(1, y, x0 - 2, "Aud", S::Track);
                    c.fill(Rect { x: x0, y, w: tw, h: arows }, S::Bed);
                    for k in tr.clips.iter().filter(|k| !has_own_sound(&t, k)) {
                        let (at, dur) = self.drawn_at(&k.id, k.at_ticks, k.duration_ticks);
                        let (a, b) = (clamp(col(at / ft)), clamp(col((at + dur) / ft)));
                        if b <= a {
                            continue;
                        }
                        let Some(asset) = t.asset(&k.asset_id) else { continue };
                        let silent = !asset.has_audio
                            || self.p.as_ref().is_some_and(|p| self.thumbs.failed(&strip::Want::Peaks { path: p.media(&asset.media_ref), dir: media::peaks_dir(&p.dir) }));
                        if silent {
                            let width = (b - a) as usize;
                            let label = if width >= 10 { "no audio" } else if width >= 4 { "none" } else { "" };
                            // A flat line through the middle of the clip, then the words.
                            for x in a..b {
                                c.set(x0 + x, y + arows - 1, '─', S::Dim);
                            }
                            if !label.is_empty() {
                                c.text(x0 + a + 1, y, b - a - 1, label, S::Dim);
                            }
                        }
                    }
                    waves.push((index, Rect { x: x0, y, w: tw, h: arows }, true));
                    y += arows;
                }
            }
        }
        // Notes lane and range.
        for n in t.notes.iter().filter(|n| n.state == "open") {
            let a = n.start_ticks / ft;
            let e = n.end_ticks.map(|e| e / ft).unwrap_or(a + 1);
            if e < first || a > first + span {
                continue;
            }
            let (ca, cb) = (clamp(col(a)), clamp(col(e)));
            for k in ca + 1..cb {
                c.set(x0 + k, y, '─', S::Hot);
            }
            c.set(x0 + ca.min(tw - 1), y, '◆', S::Hot);
            if n.end_ticks.is_some() {
                c.set(x0 + cb.min(tw - 1), y, '◆', S::Hot);
            }
        }
        if let (Some(a), b) = self.mark {
            let b = b.unwrap_or(a + 1);
            for k in clamp(col(a))..clamp(col(b)).max(clamp(col(a)) + 1) {
                c.set(x0 + k.min(tw - 1), y, '━', S::Bold);
            }
        }
        self.lane = (ruler, y, x0, tw, first, span);
        self.strip = film;
        self.waves = waves;
        self.lanes = lanes;
        // Edit mode, proposals, feedback.
        let sy = h - 3;
        match &self.edit {
            Some(Edit::Trim { left, clip, frames, tool }) => {
                let v = t.video().unwrap();
                let name = |i: usize| v.clips.get(i).map(|c| strip::pretty(&c.name)).unwrap_or_default();
                let what = match tool { Tool::Slip | Tool::Slide => name(*clip), _ => format!("{} | {}", name(*left), name(left + 1)) };
                let long = format!(" {} {frames:+} frames · {what} · {} · t next tool · ←→ · enter keep · esc ", tool.name(), tool.hint());
                let short = format!(" {} {frames:+} · t tool · ←→ · enter keep · esc ", tool.name());
                let fits = long.chars().count() as u16 <= w - 2;
                if !fits && self.msg.0.is_empty() {
                    c.text(1, sy - 1, w - 2, &format!("{what} · {}", tool.hint()), S::Accent);
                }
                c.text(1, sy, w - 2, if fits { &long } else { &short }, S::AccentFill);
            }
            Some(Edit::Inspect(i)) => {
                let long = " ↑↓ line · ←→ change (shift ×5) · type a number · ⌫ reset · s size · K keyframes · [ ] frame · { } ten · < > key to key · space play · enter keep · esc ";
                let short = " ↑↓ ←→ · number · ⌫ reset · s size · K key · []{}<> go · enter keep ";
                c.text(1, sy, w - 2, if long.chars().count() as u16 <= w - 2 { long } else { short }, if i.changed() { S::AccentFill } else { S::Select });
            }
            Some(Edit::Take { clip, pick }) => {
                let k = &t.video().unwrap().clips[*clip];
                let n = k.takes.len() + 1;
                c.text(1, sy, w - 2, &format!(" Take {} of {} for {} ({}) · arrows try · space play · enter keep · esc cancel ", pick + 1, n, k.name, t.asset(&k.asset_id).map(|a| a.label.as_str()).unwrap_or("")), S::AccentFill);
            }
            Some(Edit::Scene(_)) => {
                let (line, open) = self.scene_help();
                // In a narrow pane whole hints go, from the end, and the way out stays.
                let mut parts: Vec<&str> = line.split(" · ").collect();
                while parts.len() > 2 && parts.join(" · ").chars().count() > w.saturating_sub(2) as usize {
                    parts.remove(parts.len() - 2);
                }
                c.text(1, sy, w - 2, &parts.join(" · "), if open { S::AccentFill } else { S::Select });
            }
            None => {
                if let Some(line) = self.film_refused() {
                    c.text(1, sy, w - 2, &line, S::Warn);
                } else if let (Some(line), true) = (self.film_line(), self.pending.is_empty()) {
                    c.text(1, sy, w - 2, &line, if self.film_failed() { S::Warn } else { S::Select });
                }
                if let Some(e) = self.pending.last().filter(|_| self.film_refused().is_none()) {
                    c.text(1, sy, w - 2, &format!(" New cut {} ready: {} [v] ", e.revision, e.detail), S::Flash);
                }
            }
        }
        let open = match &self.edit { Some(Edit::Trim { frames, .. }) => *frames != 0, Some(Edit::Take { pick, .. }) => *pick > 0, Some(Edit::Inspect(i)) => i.changed(), Some(Edit::Scene(_)) => self.scene_help().1, None => false };
        let fb = match (self.unsent, self.deadline) {
            _ if open => "Trying it: enter keeps, esc drops".into(),
            (Some(_), Some(d)) => {
                let s = d.saturating_duration_since(Instant::now()).as_secs() + 1;
                format!("Telling your agent in {}:{:02}{}", s / 60, s % 60, if w < 80 { " · S now" } else { if self.keys == keys::Layout::Fcp { " · S now · X not yet" } else { " · S now · x not yet" } })
            }
            (Some(_), None) => "Kept here, not sent to your agent yet".into(),
            _ => "Your agent is up to date".into(),
        };
        let live = self.air_line();
        let (label, style) = match (self.unsent, self.sent) {
            _ if live.is_some() => live.as_ref().map(|l| (l.0, if l.1 { S::AccentFill } else { S::Select })).unwrap(),
            (None, Some(_)) => (" ✓ Sent to agent     ", S::AccentFill),
            (Some(_), _) => (" ▶ Send to agent   a ", S::AccentFill),
            _ => (" ▶ Send to agent   a ", S::Select),
        };
        let x = c.text(1, h - 2, 21, label, style);
        let shape = shape_name(t.sequence.width, t.sequence.height);
        // Only whole words: what does not fit is left out, the way to the keys last.
        let room = w.saturating_sub(x + 3) as usize;
        let mut line = fb;
        if let Some((.., words)) = &live {
            line = strip::shorten(words, room);
        }
        for part in ["   ? keys".to_string(), format!(" · {shape}"), " · , settings".into()] {
            if live.is_some() || line.chars().count() + part.chars().count() > room {
                break;
            }
            line += &part;
        }
        c.text(x + 2, h - 2, room as u16, &line, if self.unsent.is_some() { S::Hot } else { S::Dim });
        let making = self.jobs.iter().find(|j| j.state == "running").map(|j| format!("{} {}% · ", j.label, j.percent)).unwrap_or_default();
        let proxies = match self.light {
            (proxy::Mode::Off, _) => "originals only (P) · ".to_string(),
            (_, 0) => String::new(),
            (_, n) => format!("light copies ×{n}, exports use originals · "),
        };
        let _ = (making, proxies);
    }

    /// A strip of frames inside every clip of the main track.
    fn draw_strip(&mut self, t: &Timeline, live: &mut Vec<u32>) -> Result<()> {
        let Some(p) = self.p.clone() else { return Ok(()) };
        let g = self.g;
        // Over a slow line the pictures go at half size and the terminal stretches them.
        let down = if self.pics.small { 2 } else { 1 };
        // On opening, the picture you are looking at is decoded before the filmstrip asks for any.
        let opening = !self.pics.showing(SLOT_MAIN) && self.frames.pending();
        for b in self.strip.clone().into_iter().take(150) {
            let Some(k) = t.video().and_then(|v| v.clips.get(b.index)) else { continue };
            let Some(a) = t.asset(&k.asset_id) else { continue };
            let (w, h) = ((b.area.w as u32 * g.cw / down).max(2), (b.area.h as u32 * g.ch / down).max(2));
            let shape = (t.sequence.width as f64 / t.sequence.height as f64).clamp(0.4, 1.8);
            let hidden = (b.hidden * (g.cw / down) as f64) as u32;
            let full = (b.full * (g.cw / down) as f64).max(1.0);
            // A clip narrower than its picture shows the middle of it, not its left edge. In steps, so a zoom reuses them.
            let tile = (((h as f64 * shape) as u32).max(8) / 2 * 2).min((full.min(1e6) as u32).div_ceil(16) * 16);
            let path = proxy::pick(&p, p.media(&a.media_ref));
            let first = hidden / tile;
            let mut exact = String::new();
            let tiles: Vec<_> = (first..=(hidden + w - 1) / tile)
                .map(|n| {
                    let middle = ((n * tile + tile / 2) as f64).min(full - 1.0).max(0.0);
                    // Quarter seconds, so a nudge or a zoom reuses frames already made.
                    let step = crate::model::TICKS / 4;
                    let ticks = (k.source_in_ticks + k.source_at((middle / full * k.duration_ticks as f64) as i64)) / step * step;
                    let want = strip::Want::Frame { path: path.clone(), ticks, w: tile, h: h / 2 * 2 };
                    let made = if opening { None } else { self.thumbs.pic(want) };
                    exact.push(if made.is_some() { '1' } else { '0' });
                    made.or_else(|| self.thumbs.stand_in(&path, ticks, tile, h / 2 * 2))
                })
                .collect();
            let slot = SLOT_STRIP + b.index as u32;
            live.push(slot);
            let shown: String = tiles.iter().map(|x| if x.is_some() { '1' } else { '0' }).collect();
            let key = format!("{}|{}|{}|{w}x{h}|{hidden}|{:?}|{}|{}|", k.asset_id, k.source_in_ticks, k.duration_ticks, b.ends, b.picked, self.thumbs.round(&path)) + &exact + &shown;
            let film = strip::Film { w, h, tile, hidden, ends: b.ends, picked: b.picked, ink: self.look.ink(), tiles: &tiles };
            let mut drawn = None;
            self.pics.show(&mut self.out, slot, &key, b.area, 1, || {
                let img = film.draw();
                drawn = Some(std::sync::Arc::new(img.clone()));
                Some(img)
            })?;
            if let Some(img) = drawn {
                self.films.insert(k.id.clone(), img);
            }
        }
        Ok(())
    }

    /// The sound lanes as a waveform.
    fn draw_waves(&mut self, t: &Timeline, live: &mut Vec<u32>) -> Result<()> {
        let Some(p) = self.p.clone() else { return Ok(()) };
        let g = self.g;
        let down = if self.pics.small { 2 } else { 1 };
        let (_, _, _, tw, first, span) = self.lane;
        let ft = t.frame_ticks();
        for (n, (index, area, over)) in self.waves.clone().into_iter().take(16).enumerate() {
            let tr = &t.tracks[index];
            let (w, h) = ((tw as u32 * g.cw / down).max(2), (area.h as u32 * g.ch / down).max(4));
            let per = w as f64 / (span * ft) as f64;
            let mut sounds = Vec::new();
            let mut key = format!("{w}x{h}|{first}|{span}|{over}");
            for (i, k) in tr.clips.iter().enumerate() {
                let (at, dur) = self.drawn_at(&k.id, k.at_ticks, k.duration_ticks);
                let (from, to) = (((at - first * ft) as f64 * per) as i64, ((at + dur - first * ft) as f64 * per) as i64);
                if to <= 0 || from >= w as i64 {
                    continue;
                }
                let asset = t.asset(&k.asset_id);
                // Under the picture track, only clips that carry sound are drawn.
                if over && (has_own_sound(t, k) || !asset.is_some_and(|a| a.has_audio)) {
                    continue;
                }
                let want = asset.map(|a| strip::Want::Peaks { path: p.media(&a.media_ref), dir: media::peaks_dir(&p.dir) });
                if over && want.as_ref().is_some_and(|w| self.thumbs.failed(w)) {
                    continue;
                }
                let peaks = want.and_then(|w| match self.thumbs.get(w) {
                    Some(strip::Item::Peaks(v)) => Some(v),
                    _ => None,
                });
                let picked = self.picked.as_ref().is_some_and(|(id, n)| id == &tr.id && *n == i);
                let tone = if over { 3 } else if tr.role == "dialogue" { strip::tone(&t.captions, strip::line_during(&t.captions, k.at_ticks, k.duration_ticks).as_deref()) } else { 3 };
                // The picture covers the same cells as the label above it, so the two are one block.
                let cell = w as f64 / tw as f64;
                let edge = |x: i64| ((x as f64 / cell).floor() * cell) as i64;
                let (a, b) = (edge(from), edge(to).max(edge(from) + cell as i64));
                let pace = k.source_len() as f64 / k.duration_ticks.max(1) as f64;
                let source_in = k.source_in_ticks + ((a - from) as f64 / per * pace) as i64;
                key.push_str(&format!("|{}:{a}:{b}:{source_in}:{}{}{tone}", k.asset_id, u8::from(peaks.is_some()), u8::from(picked)));
                sounds.push(strip::Sound { from: a, to: b, source_in, ticks_per_px: pace / per, peaks, picked, tone });
            }
            let (slot, ink) = (SLOT_WAVE + n as u32, self.look.ink());
            live.push(slot);
            self.pics.show(&mut self.out, slot, &key, area, 1, || Some(if over { strip::wave_over(w, h, &sounds, ink) } else { strip::wave(w, h, &sounds, ink) }))?;
        }
        Ok(())
    }

    /// A hairline through every lane at the playhead, placed to the pixel, and one where a drop would go.
    fn draw_head(&mut self, live: &mut Vec<u32>) -> Result<()> {
        let g = self.g;
        let (ruler, bottom, x0, tw, first, span) = self.lane;
        if self.view != View::Cut || self.help || bottom <= ruler + 1 {
            return Ok(());
        }
        // From the ruler, where its handle sits, to the bottom of the last lane.
        let height = bottom - ruler;
        let drop = match self.drag {
            Some(Drag::Clip { moving: true, .. } | Drag::Asset { moving: true, .. }) if self.mouse_at.0 >= x0 && self.mouse_at.0 < x0 + tw => {
                let f = self.frame_at_col(self.mouse_at.0);
                self.t.as_ref().map(|t| {
                    let to = crate::add::insert_index(t, f);
                    t.video().and_then(|v| v.clips.get(to).map(|c| c.at_ticks).or_else(|| v.clips.last().map(|c| c.at_ticks + c.duration_ticks))).unwrap_or(0) / t.frame_ticks()
                })
            }
            _ => None,
        };
        for (slot, frame, thick, cap, colour) in [(SLOT_HEAD, Some(self.frame), 2, true, self.look.ink().head), (SLOT_DROP, drop, 5, false, self.look.ink().drop)] {
            let Some(f) = frame.filter(|f| *f >= first && *f <= first + span) else {
                self.pics.hide(&mut self.out, slot)?;
                continue;
            };
            let px = ((f - first) as f64 * (tw as u32 * g.cw) as f64 / span as f64) as u32;
            let px = px.min((tw as u32 * g.cw).saturating_sub(thick));
            // The line sits in the middle of its picture; the picture is slid, never sent again.
            let left = (x0 as u32 * g.cw + px).saturating_sub((g.cw - thick) / 2);
            let area = Rect { x: (left / g.cw) as u16, y: ruler, w: 1, h: height };
            live.push(slot);
            let (h, ch) = (height as u32 * g.ch, g.ch);
            self.pics.pin(&mut self.out, slot, &format!("head{}x{h}x{thick}", g.cw), area, left % g.cw, 3, || strip::head(g.cw, h, ch, thick, cap, colour))?;
        }
        Ok(())
    }

    /// New clips fly from the picture into their slot.
    fn draw_fly(&mut self, t: &Timeline, live: &mut Vec<u32>) -> Result<()> {
        let Some(f) = &self.fly else { return Ok(()) };
        let age = f.start.elapsed().as_secs_f64();
        let (clips, pop) = (f.clips.clone(), if f.pop { extra::POP } else { 0.0 });
        let (ruler, _, x0, tw, first, span) = self.lane;
        let Some(p) = self.p.clone() else { return Ok(()) };
        let pr = self.preview_rect();
        let big = fit(self.g, pr, t.sequence.width, t.sequence.height);
        let ft = t.frame_ticks();
        let g = self.g;
        for (n, id) in clips.iter().take(3).enumerate() {
            let Some((track, k)) = t.tracks.iter().enumerate().filter(|(_, k)| k.kind == "video").find_map(|(i, tr)| tr.clips.iter().find(|c| &c.id == id).map(|c| (i, c))) else { continue };
            let local = ((age - pop - n as f64 * 0.09) / 0.6).clamp(0.0, 1.0);
            if local >= 1.0 {
                continue;
            }
            let e = if local < 0.5 { 4.0 * local.powi(3) } else { 1.0 - (-2.0 * local + 2.0).powi(3) / 2.0 };
            // Arrival: grows from just above the picture with a small overshoot.
            let a = if pop > 0.0 { (age / pop).clamp(0.0, 1.0) } else { 1.0 };
            let grow = 1.0 + 2.7 * (a - 1.0).powi(3) + 1.7 * (a - 1.0).powi(2);
            let grow = 0.35 + 0.65 * grow;
            let slot = SLOT_FLY + n as u32;
            live.push(slot);
            let (pw, ph) = self.picture_size(Rect { x: 0, y: 0, w: 24, h: 12 }, t);
            let mid = k.at_ticks / ft + k.duration_ticks / ft / 2;
            let dest_col = x0 as i64 + (mid - first) * tw as i64 / span;
            let lane = self.lanes.iter().find(|l| l.0 == track);
            let dest_row = lane.map(|l| l.1).unwrap_or(ruler + 1);
            let (bw, bh) = ((big.w as f64 * grow).min(g.cols as f64), (big.h as f64 * grow).min(g.rows as f64));
            let (sx, sy) = ((big.x as f64 + (big.w as f64 - bw) / 2.0) * g.cw as f64, (big.y as f64 + (big.h as f64 - bh) / 2.0 - (1.0 - a) * 2.0) * g.ch as f64);
            let eh = lane.map(|l| l.2.saturating_sub(1).max(1)).unwrap_or(1) as f64;
            let ew = (eh * g.ch as f64 * t.sequence.width as f64 / t.sequence.height as f64 / g.cw as f64).round().max(2.0);
            let (dx, dy) = ((dest_col.clamp(0, g.cols as i64 - 5) as f64 - 1.0).max(0.0) * g.cw as f64, dest_row as f64 * g.ch as f64);
            let cols = (bw + (ew - bw) * e).round().max(2.0) as u16;
            let rows = (bh + (eh - bh) * e).round().max(1.0) as u16;
            let arc = (g.ch as f64 * 4.0) * 4.0 * e * (1.0 - e);
            // Its middle, not its first frame: many shots start on black or white.
            let at = mid;
            self.pics.show(&mut self.out, slot, &format!("fly{}{}", k.id, k.asset_id), big, 5, || media::cut_frame(&p, t, at, pw, ph).ok())?;
            self.pics.glide(&mut self.out, slot, g, sx + (dx - sx) * e, sy + (dy - sy) * e - arc, cols, rows)?;
        }
        Ok(())
    }

    /// Compare, Board, Export and Gallery: the screens drawn in vermilion on near-black.
    fn calm(&self) -> bool {
        !self.help && matches!(self.view, View::Compare | View::Board | View::Export | View::Gallery)
    }

    fn text_input(&self, c: &mut Canvas, i: &Input) {
        let beside = self.note_beside();
        let r = beside.unwrap_or(Rect { x: (c.w - c.w.min(72)) / 2, y: c.h.saturating_sub(10), w: c.w.min(72), h: 7 });
        let w = r.w;
        let calm = self.calm();
        c.fill(r, if calm { S::Ground } else { S::Plain });
        c.frame(r, if calm { S::Ver } else { S::Accent });
        let (title, text, foot) = match i {
            Input::Note { start, end, text, keep } => (
                match end { Some(e) => format!(" Note on F{start} to F{e} "), None => format!(" Note on F{start} ") },
                text,
                if beside.is_some() { "enter save · esc close".into() } else { format!("enter save · esc close · tab [{}] leave the audio where it is", if *keep { "x" } else { " " }) },
            ),
            Input::Card { kind, text } => (format!(" New {} card ", kind), text, "enter save · esc close".to_string()),
            Input::Words { id, text, .. } => (if id.is_some() { " Text on the picture ".to_string() } else { " New text on the picture ".to_string() }, text, "enter save · esc close · empty removes".to_string()),
            Input::Marker { frame, text } => (format!(" Marker at F{frame} "), text, "enter save · esc close · empty removes the marker".to_string()),
            Input::Goto { text } => (" Go to time ".to_string(), text, "type 00:01:00:00 or just digits · enter go · esc close".to_string()),
        };
        c.text(r.x + 2, r.y, w - 4, &title, if calm { S::VerFill } else { S::AccentFill });
        let chars: Vec<char> = format!("{text}▏").chars().collect();
        let per = w as usize - 4;
        let lines: Vec<_> = chars.chunks(per).collect();
        for (n, l) in lines.iter().rev().take(3).rev().enumerate() {
            c.text(r.x + 2, r.y + 1 + n as u16, w - 4, &l.iter().collect::<String>(), if calm { S::Ink } else { S::Bold });
        }
        c.text(r.x + 2, r.y + 5, w - 4, &foot, if calm { S::Mute } else { S::Dim });
    }
}

/// The frame's shape the way a person says it.
fn shape_name(w: u32, h: u32) -> String {
    let r = w as f64 / h.max(1) as f64;
    for (name, v) in [("Vertical 9:16", 9.0 / 16.0), ("Wide 16:9", 16.0 / 9.0), ("Square 1:1", 1.0), ("Portrait 4:5", 0.8)] {
        if (r - v).abs() < 0.02 {
            return name.into();
        }
    }
    format!("{w}x{h}")
}

fn picture_at(t: &Timeline, f: i64) -> Option<(String, i64)> {
    let k = &t.video()?.clips[t.clip_at(f)?];
    Some((k.asset_id.clone(), k.source_in_ticks + k.source_at(f * t.frame_ticks() - k.at_ticks)))
}

fn same(a: &crate::model::Clip, b: &crate::model::Clip) -> bool {
    a.name == b.name && a.asset_id == b.asset_id && a.source_in_ticks == b.source_in_ticks && a.duration_ticks == b.duration_ticks && a.at_ticks == b.at_ticks
}

fn is_image(p: &str) -> bool {
    let p = p.to_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".gif"].iter().any(|e| p.ends_with(e)) && std::path::Path::new(&p).is_absolute()
}

