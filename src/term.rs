//! The terminal, through notcurses: cell grid, block-glyph blitting, keyboard.
//!
//! This is the only module that touches notcurses. Everything else deals in RGBA buffers, so a
//! different output (a web canvas, a video encoder) can take its place later.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr;

use libnotcurses_sys::c_api::{self, ffi};

use crate::{NAME, Result};

unsafe extern "C" {
    /// Columns libc gives a character, or -1 if it does not know it as printable.
    safe fn wcwidth(c: libc::wchar_t) -> libc::c_int;
}

/// Block-glyph sets, in order of increasing density.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Blitter {
    Half,
    Quadrant,
    Sextant,
    Octant,
}

impl Blitter {
    /// Sub-pixels per cell as (columns, rows).
    pub fn subpixels(self) -> (u32, u32) {
        match self {
            Self::Half => (1, 2),
            Self::Quadrant => (2, 2),
            Self::Sextant => (2, 3),
            Self::Octant => (2, 4),
        }
    }

    /// A character only this glyph set uses, for testing what will carry it.
    pub fn sample(self) -> char {
        match self {
            Self::Half => '\u{2580}',
            Self::Quadrant => '\u{259A}',
            Self::Sextant => '\u{1FB17}',
            Self::Octant => '\u{1CD00}',
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Half => "half-block",
            Self::Quadrant => "quadrant",
            Self::Sextant => "sextant",
            Self::Octant => "octant",
        }
    }

    fn ffi(self) -> ffi::ncblitter_e {
        match self {
            Self::Half => ffi::ncblitter_e_NCBLIT_2x1,
            Self::Quadrant => ffi::ncblitter_e_NCBLIT_2x2,
            Self::Sextant => ffi::ncblitter_e_NCBLIT_3x2,
            Self::Octant => ffi::ncblitter_e_NCBLIT_4x2,
        }
    }
}

/// What notcurses believes the terminal can do.
#[derive(Clone, Copy, Debug)]
pub struct Caps {
    pub rgb: bool,
    pub quadrants: bool,
    pub sextants: bool,
    pub octants: bool,
}

impl Caps {
    pub fn supports(&self, blitter: Blitter) -> bool {
        match blitter {
            Blitter::Half => true,
            Blitter::Quadrant => self.quadrants,
            Blitter::Sextant => self.sextants,
            Blitter::Octant => self.octants,
        }
    }

    /// Densest glyph set notcurses detected.
    pub fn best(&self) -> Blitter {
        [Blitter::Octant, Blitter::Sextant, Blitter::Quadrant]
            .into_iter()
            .find(|&blitter| self.supports(blitter))
            .unwrap_or(Blitter::Half)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A key that types a character, with shift already applied to it. Keys held down with
    /// control or alt are not among these.
    Char(char),
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    /// The terminal changed size.
    Resize,
    /// Input is closed.
    Eof,
    /// Something a mouse did. It comes only once [`Term::hear_mouse`] has asked for it.
    Mouse(Mouse),
    /// The window of the terminal came to the front, or went to the back. It comes only
    /// once [`Term::hear_mouse`] has asked, and only from a terminal that tells.
    Focus(bool),
    Other,
}

/// A button of a mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// What a mouse did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseDid {
    /// A button went down.
    Down(Button),
    /// The mouse came over another cell with the button held.
    Dragged(Button),
    /// The button was let go.
    Up(Button),
    /// The wheel was turned a step: away from the hand, or towards it.
    WheelUp,
    WheelDown,
}

/// Something a mouse did, and the cell it was over: columns and lines from the top left
/// of the terminal, counted from nought.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mouse {
    pub did: MouseDid,
    pub x: u32,
    pub y: u32,
}

/// The button that is down, and the cell it was last reported over.
type Held = Option<(Button, u32, u32)>;

/// The keys that turn a letter into a command instead of text when held down with it.
const CHORD: u32 = ffi::NCKEY_MOD_CTRL
    | ffi::NCKEY_MOD_ALT
    | ffi::NCKEY_MOD_SUPER
    | ffi::NCKEY_MOD_HYPER
    | ffi::NCKEY_MOD_META;

/// A colour as red, green and blue.
pub type Rgb8 = [u8; 3];

/// Names a panel made by [`Term::add_panel`].
#[derive(Clone, Copy)]
pub struct PanelId(usize);

/// An image that was turned into glyphs, and is kept as them.
struct Kept {
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    blitter: Blitter,
}

pub struct Term {
    nc: *mut ffi::notcurses,
    plane: *mut ffi::ncplane,
    /// Planes that lie over the picture. notcurses frees them when it stops.
    panels: Vec<*mut ffi::ncplane>,
    /// A plane that never shows, for the glyphs of an image that is drawn again and again,
    /// and the image whose glyphs are on it. notcurses frees the plane when it stops.
    keeping: Option<*mut ffi::ncplane>,
    kept: Option<Kept>,
    /// The terminal has been asked to report the mouse.
    mouse: bool,
    held: Held,
    /// Keys that were read ahead of their turn, to see whether they were one report.
    read_ahead: VecDeque<Key>,
}

/// Leave the signals that tell of a resized terminal to notcurses. This has to be called
/// before any thread is started.
///
/// notcurses waits for those signals on a thread of its own, and blocks them on the thread
/// it is started from so that its own is the one to get them. A thread that was started
/// before notcurses, such as the one that plays the sound, knows nothing of that and takes
/// them. notcurses then does not hear of a resize until the next key wakes it. Blocked here,
/// first thing, they stay blocked on every thread started later.
pub fn leave_resizes_to_notcurses() {
    // SAFETY: the set is a local value, set up by sigemptyset before it is used, and
    // changing the signal mask of the calling thread is safe at any time.
    unsafe {
        let mut signals: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut signals);
        libc::sigaddset(&mut signals, libc::SIGWINCH);
        libc::sigaddset(&mut signals, libc::SIGCONT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &signals, ptr::null_mut());
    }
}

/// Which notcurses the program runs with, as the library says it of itself.
pub fn notcurses_version() -> String {
    // SAFETY: the function takes nothing, and gives back a string that ends in a zero byte
    // and is kept by notcurses for as long as the library is loaded.
    let version = unsafe { std::ffi::CStr::from_ptr(ffi::notcurses_version()) };
    version.to_string_lossy().into_owned()
}

/// The line that a plane is put at so as not to show: far above any terminal.
const OUT_OF_SIGHT: i32 = -4096;

/// A notcurses channel: a colour with how much of what lies under it shows through.
fn channel(colour: Rgb8, alpha: u32) -> u64 {
    let [red, green, blue] = colour.map(u64::from);
    // The first constant marks the colour as set, rather than the terminal's default.
    u64::from(ffi::NC_BGDEFAULT_MASK) | u64::from(alpha) | red << 16 | green << 8 | blue
}

impl Term {
    /// Take over the terminal. It is restored when the value is dropped.
    pub fn new() -> Result<Self> {
        let options = ffi::notcurses_options {
            termtype: ptr::null(),
            loglevel: ffi::ncloglevel_e_NCLOGLEVEL_SILENT,
            margin_t: 0,
            margin_r: 0,
            margin_b: 0,
            margin_l: 0,
            flags: u64::from(ffi::NCOPTION_SUPPRESS_BANNERS),
        };
        // SAFETY: `options` outlives the call, and a null FILE* selects stdout. The core
        // initialiser is enough: frames arrive already decoded, so notcurses' own media
        // support is never used.
        let nc = unsafe { ffi::notcurses_core_init(&options, ptr::null_mut()) };
        if nc.is_null() {
            return Err(
                format!("notcurses could not start; {NAME} needs an interactive terminal").into(),
            );
        }
        // SAFETY: `nc` is a live context, which always has a standard plane.
        let plane = unsafe { ffi::notcurses_stdplane(nc) };
        Ok(Self {
            nc,
            plane,
            panels: Vec::new(),
            keeping: None,
            kept: None,
            mouse: false,
            held: None,
            read_ahead: VecDeque::new(),
        })
    }

    /// Ask the terminal to report the mouse: its buttons going down and coming up, the
    /// mouse moving with a button held, and the wheel. Returns whether it could be asked.
    /// notcurses gives the mouse back when it stops.
    ///
    /// While a program has the mouse, a terminal selects text with it only with the shift
    /// key held.
    ///
    /// The terminal is also asked to tell when its window comes to the front and goes to
    /// the back, which comes out of `poll` as [`Key::Focus`]. The click that brings a
    /// window to the front is reported like any other, and with this it can be told from
    /// one that was meant for what is under it.
    pub fn hear_mouse(&mut self) -> bool {
        let events = ffi::NCMICE_BUTTON_EVENT | ffi::NCMICE_DRAG_EVENT;
        // SAFETY: the context is live.
        if unsafe { ffi::notcurses_mice_enable(self.nc, events) } != 0 {
            return false;
        }
        self.mouse = true;
        tell_the_terminal(SHIFT_IS_YOURS);
        tell_the_terminal(REPORT_FOCUS);
        true
    }

    /// Terminal size as (columns, rows).
    pub fn size(&self) -> (u32, u32) {
        let (mut rows, mut cols) = (0, 0);
        // SAFETY: the plane is live and both out-pointers are valid.
        unsafe { ffi::ncplane_dim_yx(self.plane, &mut rows, &mut cols) };
        (cols, rows)
    }

    /// Size of one cell in screen pixels as (width, height), if the terminal reports it.
    pub fn cell_pixels(&self) -> Option<(u32, u32)> {
        let (mut height, mut width) = (0, 0);
        // SAFETY: the plane is live; the geometry arguments may be null.
        unsafe {
            ffi::ncplane_pixel_geom(
                self.plane,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut height,
                &mut width,
                ptr::null_mut(),
                ptr::null_mut(),
            );
        }
        (width > 0 && height > 0).then_some((width, height))
    }

    pub fn caps(&self) -> Caps {
        // SAFETY: the context is live and the returned pointer is valid for its lifetime.
        let caps = unsafe { &*ffi::notcurses_capabilities(self.nc) };
        Caps {
            rgb: caps.rgb,
            quadrants: caps.quadrants,
            sextants: caps.sextants,
            octants: caps.octants,
        }
    }

    /// Whether libc counts `ch` as a printable character.
    ///
    /// tmux applies the same test, with the same libc, and silently discards what fails it.
    pub fn libc_knows(&self, ch: char) -> bool {
        // The answer depends on the process locale, which notcurses set from the environment
        // when this value was created.
        wcwidth(ch as libc::wchar_t) >= 0
    }

    /// Declare that the terminal can draw `blitter`, overriding detection.
    ///
    /// notcurses enables a glyph set only for terminals it knows to draw it well. Inside tmux it
    /// sees tmux rather than the real terminal and allows half blocks only, and it withholds
    /// octants unless libc knows Unicode 16. The user can see the screen; notcurses cannot.
    pub fn force_blitter(&mut self, blitter: Blitter) {
        // SAFETY: notcurses_capabilities() returns the address of the capability struct inside
        // the context (`return &n->tcache.caps;` in notcurses 3.0.17), which this value owns
        // exclusively. There is no public setter, so this leans on that implementation detail.
        let caps = unsafe { &mut *ffi::notcurses_capabilities(self.nc).cast_mut() };
        match blitter {
            Blitter::Half => caps.halfblocks = true,
            Blitter::Quadrant => caps.quadrants = true,
            Blitter::Sextant => caps.sextants = true,
            Blitter::Octant => caps.octants = true,
        }
    }

    /// Draw an RGBA image with its top-left corner at cell (`x`, `y`), one image pixel per
    /// sub-pixel. Nothing reaches the screen until `render`.
    pub fn blit(
        &mut self,
        rgba: &[u8],
        width: u32,
        height: u32,
        x: u32,
        y: u32,
        blitter: Blitter,
    ) -> Result<()> {
        blit_onto(self.nc, self.plane, rgba, width, height, x, y, blitter)
    }

    /// Draw an RGBA image as [`Term::blit`] does. The glyphs it is turned into are kept,
    /// and are put down again for as long as the same image is drawn, wherever it goes.
    ///
    /// Turning pixels into glyphs is most of what a picture costs here: some nine
    /// milliseconds for one that takes a quarter of a full screen. A picture that lies
    /// behind a list is drawn every time the list is, ten times a second, and stays as it
    /// is from one time to the next.
    pub fn blit_kept(
        &mut self,
        rgba: &[u8],
        width: u32,
        height: u32,
        x: u32,
        y: u32,
        blitter: Blitter,
    ) -> Result<()> {
        let (sub_x, sub_y) = blitter.subpixels();
        let (cols, rows) = (width.div_ceil(sub_x).max(1), height.div_ceil(sub_y).max(1));
        let keeping = match self.keeping {
            Some(keeping) => keeping,
            None => {
                let keeping = self.new_plane()?;
                self.keeping = Some(keeping);
                keeping
            }
        };
        let same = |kept: &Kept| {
            (kept.width, kept.height, kept.blitter) == (width, height, blitter) && kept.rgba == rgba
        };
        if !self.kept.as_ref().is_some_and(same) {
            // Whatever comes of this, the glyphs that were kept are gone.
            self.kept = None;
            // SAFETY: the plane is live. Nothing of the old content is kept, so the keep
            // arguments are all zero.
            unsafe {
                ffi::ncplane_resize(keeping, 0, 0, 0, 0, 0, 0, rows, cols);
                ffi::ncplane_erase(keeping);
            }
            blit_onto(self.nc, keeping, rgba, width, height, 0, 0, blitter)?;
            self.kept = Some(Kept {
                rgba: rgba.to_vec(),
                width,
                height,
                blitter,
            });
        }
        // The glyphs go down onto the plane that shows as if the two were all there is:
        // what was kept, over what has been drawn so far. notcurses is told where both by
        // where the plane lies and by the numbers it is handed, and whichever of the two
        // it goes by, they say the same. Then the plane goes back to where it never shows.
        // SAFETY: both planes are live, and are not the same plane.
        let down = unsafe {
            ffi::ncplane_move_yx(keeping, y as i32, x as i32);
            let down =
                ffi::ncplane_mergedown(keeping, self.plane, 0, 0, rows, cols, y as i32, x as i32);
            ffi::ncplane_move_yx(keeping, OUT_OF_SIGHT, 0);
            down
        };
        if down == 0 {
            Ok(())
        } else {
            Err("notcurses could not put the picture where it goes".into())
        }
    }

    /// Make a plane of one cell that does not show.
    fn new_plane(&mut self) -> Result<*mut ffi::ncplane> {
        let options = ffi::ncplane_options {
            y: OUT_OF_SIGHT,
            x: 0,
            rows: 1,
            cols: 1,
            userptr: ptr::null_mut(),
            name: ptr::null(),
            resizecb: None,
            flags: 0,
            margin_b: 0,
            margin_r: 0,
        };
        // SAFETY: the parent plane is live and `options` outlives the call.
        let plane = unsafe { ffi::ncplane_create(self.plane, &options) };
        if plane.is_null() {
            return Err("notcurses could not make a plane".into());
        }
        Ok(plane)
    }

    /// Write text at cell (`x`, `y`), white on black, clipped to the terminal.
    pub fn put_text(&mut self, x: u32, y: u32, text: &str) {
        self.text(x, y, text, [255, 255, 255], [0, 0, 0]);
    }

    /// Write text at cell (`x`, `y`) in `colour` on `ground`, clipped to the terminal.
    /// Returns the columns the text took.
    pub fn text(&mut self, x: u32, y: u32, text: &str, colour: Rgb8, ground: Rgb8) -> u32 {
        let [red, green, blue] = colour.map(u32::from);
        let [ground_red, ground_green, ground_blue] = ground.map(u32::from);
        // SAFETY: the plane is live.
        unsafe {
            ffi::ncplane_set_fg_rgb8(self.plane, red, green, blue);
            ffi::ncplane_set_bg_rgb8(self.plane, ground_red, ground_green, ground_blue);
        }
        put_clusters(self.plane, x, y, text, &mut |_| {})
    }

    /// Write text at cell (`x`, `y`) in `colour`, clipped to the terminal, on a ground that
    /// need not be the same from one cell to the next: `ground` gives its colour for a
    /// column. That is how text is written over a picture, which can give a cell with a
    /// letter in it no more than the colour behind the letter. Returns the columns the text
    /// took.
    pub fn text_over(
        &mut self,
        x: u32,
        y: u32,
        text: &str,
        colour: Rgb8,
        ground: &dyn Fn(u32) -> Rgb8,
    ) -> u32 {
        let [red, green, blue] = colour.map(u32::from);
        let plane = self.plane;
        // SAFETY: the plane is live.
        unsafe { ffi::ncplane_set_fg_rgb8(plane, red, green, blue) };
        put_clusters(plane, x, y, text, &mut |column| {
            let [red, green, blue] = ground(column).map(u32::from);
            // SAFETY: the plane is live.
            unsafe { ffi::ncplane_set_bg_rgb8(plane, red, green, blue) };
        })
    }

    /// Have every cell that nothing is drawn on show `colour`, in place of whatever the
    /// terminal shows behind its text. It takes effect at the next `erase`.
    pub fn set_backdrop(&mut self, colour: Rgb8) {
        let ground = channel(colour, ffi::NCALPHA_OPAQUE);
        // SAFETY: the plane is live and the string is NUL-terminated.
        unsafe { ffi::ncplane_set_base(self.plane, c" ".as_ptr(), 0, ground << 32 | ground) };
    }

    /// Make a panel: a see-through pane over the picture, for text. What is under it shows
    /// through at half brightness. It is not on screen until it is placed.
    pub fn add_panel(&mut self) -> Result<PanelId> {
        let plane = self.new_plane()?;
        // A cell nothing was written to has no glyph of its own, so the glyph under it shows,
        // with both of its colours blended half and half with black.
        let black = channel([0, 0, 0], ffi::NCALPHA_BLEND);
        // SAFETY: the plane is live and the empty string is NUL-terminated.
        unsafe { ffi::ncplane_set_base(plane, c"".as_ptr(), 0, black << 32 | black) };
        self.panels.push(plane);
        Ok(PanelId(self.panels.len() - 1))
    }

    /// Put a panel at cell (`x`, `y`) with the given size in cells, and clear it.
    pub fn place_panel(&mut self, id: PanelId, x: u32, y: u32, width: u32, height: u32) {
        let plane = self.panels[id.0];
        // SAFETY: the plane is live. Nothing of the old content is kept, so the keep
        // arguments are all zero.
        unsafe {
            ffi::ncplane_resize(plane, 0, 0, 0, 0, 0, 0, height.max(1), width.max(1));
            ffi::ncplane_move_yx(plane, y as i32, x as i32);
            ffi::ncplane_erase(plane);
        }
    }

    /// Take a panel off the screen.
    pub fn hide_panel(&mut self, id: PanelId) {
        // SAFETY: the plane is live. A plane may lie wholly outside the terminal.
        unsafe { ffi::ncplane_move_yx(self.panels[id.0], OUT_OF_SIGHT, 0) };
    }

    /// Write text on a panel at cell (`x`, `y`) of it, clipped to the panel. Returns the
    /// columns the text took.
    pub fn panel_text(&mut self, id: PanelId, x: u32, y: u32, text: &str, colour: Rgb8) -> u32 {
        let plane = self.panels[id.0];
        let [red, green, blue] = colour.map(u32::from);
        // SAFETY: the plane is live.
        unsafe {
            ffi::ncplane_set_fg_rgb8(plane, red, green, blue);
            ffi::ncplane_set_bg_rgb8(plane, 0, 0, 0);
            ffi::ncplane_set_bg_alpha(plane, ffi::NCALPHA_BLEND as i32);
        }
        put_clusters(plane, x, y, text, &mut |_| {})
    }

    /// Clear everything drawn so far.
    pub fn erase(&mut self) {
        // SAFETY: the plane is live.
        unsafe { ffi::ncplane_erase(self.plane) };
    }

    /// Put everything drawn so far on screen.
    pub fn render(&mut self) -> Result<()> {
        // SAFETY: the plane is live.
        let ok = unsafe {
            ffi::ncpile_render(self.plane) == 0 && ffi::ncpile_rasterize(self.plane) == 0
        };
        if ok {
            Ok(())
        } else {
            Err("writing to the terminal failed".into())
        }
    }

    /// Pick up a changed terminal size and repaint.
    pub fn refresh(&mut self) -> Result<()> {
        // SAFETY: the context is live; the size out-pointers may be null.
        let ok = unsafe { ffi::notcurses_refresh(self.nc, ptr::null_mut(), ptr::null_mut()) == 0 };
        if ok {
            Ok(())
        } else {
            Err("repainting the terminal failed".into())
        }
    }

    /// Next pending input event. Never blocks.
    pub fn poll(&mut self) -> Option<Key> {
        if !self.mouse {
            return self.read();
        }
        // Only a terminal that was asked reports where its window is.
        let mut read_ahead = std::mem::take(&mut self.read_ahead);
        let key = next_key(&mut || self.read(), &mut read_ahead);
        self.read_ahead = read_ahead;
        key
    }

    /// Next pending input event as notcurses gives it. Never blocks.
    fn read(&mut self) -> Option<Key> {
        // notcurses takes an absolute deadline on the monotonic clock. Zero has always passed.
        let deadline = ffi::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: ncinput is plain data, for which all-zero is a valid value.
        let mut input: ffi::ncinput = unsafe { std::mem::zeroed() };
        // SAFETY: the context is live and both pointers are valid for the call.
        let id = unsafe { ffi::notcurses_get(self.nc, &deadline, &mut input) };
        match id {
            0 | u32::MAX => None, // nothing pending, or an input error
            // A mouse that was not asked for is not listened to. Reports of it come all the
            // same from a terminal that some other program left the mouse switched on in.
            c_api::NCKEY_MOTION..=c_api::NCKEY_BUTTON11 if !self.mouse => Some(Key::Other),
            // The mouse comes before the keys that are let go: a button coming up counts.
            c_api::NCKEY_MOTION..=c_api::NCKEY_BUTTON11 => {
                let released = input.evtype == ffi::ncintype_e_NCTYPE_RELEASE;
                let mouse = mouse_did(id, released, input.x, input.y, &mut self.held);
                Some(mouse.map_or(Key::Other, Key::Mouse))
            }
            _ if input.evtype == ffi::ncintype_e_NCTYPE_RELEASE => Some(Key::Other),
            c_api::NCKEY_RESIZE => Some(Key::Resize),
            c_api::NCKEY_EOF => Some(Key::Eof),
            c_api::NCKEY_LEFT => Some(Key::Left),
            c_api::NCKEY_RIGHT => Some(Key::Right),
            c_api::NCKEY_UP => Some(Key::Up),
            c_api::NCKEY_DOWN => Some(Key::Down),
            c_api::NCKEY_PGUP => Some(Key::PageUp),
            c_api::NCKEY_PGDOWN => Some(Key::PageDown),
            c_api::NCKEY_HOME => Some(Key::Home),
            c_api::NCKEY_END => Some(Key::End),
            c_api::NCKEY_ENTER => Some(Key::Enter),
            c_api::NCKEY_ESC => Some(Key::Escape),
            c_api::NCKEY_TAB => Some(Key::Tab),
            c_api::NCKEY_BACKSPACE => Some(Key::Backspace),
            c_api::NCKEY_DEL => Some(Key::Delete),
            // Control and U is not the letter U.
            _ if input.modifiers & CHORD != 0 => Some(Key::Other),
            // A terminal that reports keys one by one gives the key and, apart from it, the
            // text it types: `=` and `+` for the plus sign. The text is what is wanted.
            // notcurses fills it in with the key itself where the terminal gave none.
            _ => Some(typed(input.eff_text[0])),
        }
    }
}

/// Draw an RGBA image on `plane` with its top-left corner at cell (`x`, `y`) of it, one
/// image pixel per sub-pixel.
#[allow(clippy::too_many_arguments)]
fn blit_onto(
    nc: *mut ffi::notcurses,
    plane: *mut ffi::ncplane,
    rgba: &[u8],
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    blitter: Blitter,
) -> Result<()> {
    assert_eq!(
        rgba.len(),
        width as usize * height as usize * 4,
        "buffer does not match its dimensions"
    );
    // SAFETY: the buffer holds `height` rows of `width` RGBA pixels, as asserted above;
    // notcurses copies it.
    let visual = unsafe {
        ffi::ncvisual_from_rgba(
            rgba.as_ptr().cast::<c_void>(),
            height as i32,
            (width * 4) as i32,
            width as i32,
        )
    };
    if visual.is_null() {
        return Err("notcurses rejected the frame".into());
    }
    let options = ffi::ncvisual_options {
        n: plane,
        scaling: ffi::ncscale_e_NCSCALE_NONE,
        y: y as i32,
        x: x as i32,
        begy: 0,
        begx: 0,
        leny: 0,
        lenx: 0,
        blitter: blitter.ffi(),
        // Fail instead of silently falling back to a coarser glyph set: the frame was
        // sized for this one.
        flags: u64::from(ffi::NCVISUAL_OPTION_NODEGRADE),
        transcolor: 0,
        pxoffy: 0,
        pxoffx: 0,
    };
    // SAFETY: context, visual and options are all live for the duration of the calls.
    let drawn = unsafe {
        let drawn = ffi::ncvisual_blit(nc, visual, &options);
        ffi::ncvisual_destroy(visual);
        drawn
    };
    if drawn.is_null() {
        return Err(format!("notcurses cannot draw {} glyphs here", blitter.name()).into());
    }
    Ok(())
}

/// What the mouse did, made out from a report of notcurses: `id` is the key it names the
/// report by, `released` says that a button came up, and `x` and `y` are the cell.
///
/// notcurses does not say when a report is of the mouse moving with a button held. Such a
/// report looks like the button going down again. So `held` keeps the button that is down
/// and the cell it was last reported over, and a button that goes down while it is held
/// has been dragged. A report over the same cell again says nothing new and gives `None`:
/// a terminal that reports the mouse by the pixel sends many of those.
fn mouse_did(id: u32, released: bool, x: i32, y: i32, held: &mut Held) -> Option<Mouse> {
    let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
    let button = match id {
        // The wheel is a button that only goes down.
        c_api::NCKEY_SCROLL_UP | c_api::NCKEY_SCROLL_DOWN if released => return None,
        c_api::NCKEY_SCROLL_UP => {
            let did = MouseDid::WheelUp;
            return Some(Mouse { did, x, y });
        }
        c_api::NCKEY_SCROLL_DOWN => {
            let did = MouseDid::WheelDown;
            return Some(Mouse { did, x, y });
        }
        c_api::NCKEY_BUTTON1 => Button::Left,
        c_api::NCKEY_BUTTON2 => Button::Middle,
        c_api::NCKEY_BUTTON3 => Button::Right,
        // The mouse moving with no button down, the wheel turned sideways, and buttons
        // beyond the third.
        _ => return None,
    };
    let did = if released {
        if matches!(held, Some((down, ..)) if *down == button) {
            *held = None;
        }
        MouseDid::Up(button)
    } else {
        match *held {
            Some((down, at_x, at_y)) if down == button => {
                if (at_x, at_y) == (x, y) {
                    return None;
                }
                *held = Some((button, x, y));
                MouseDid::Dragged(button)
            }
            _ => {
                *held = Some((button, x, y));
                MouseDid::Down(button)
            }
        }
    };
    Some(Mouse { did, x, y })
}

/// The next key from `read`, with a report that the window of the terminal came to the
/// front or went to the back made out for what it is.
///
/// A terminal sends `ESC [ I` and `ESC [ O` for those. notcurses does not know them and
/// hands them on as three keys: escape, a bracket and a letter. All three arrive in one
/// go, where somebody typing them would not be that quick, so an escape with the other two
/// already waiting behind it is taken for the report. `read_ahead` keeps the keys that were
/// looked at and were something else, for the next calls.
fn next_key(read: &mut impl FnMut() -> Option<Key>, read_ahead: &mut VecDeque<Key>) -> Option<Key> {
    let mut next = |read_ahead: &mut VecDeque<Key>| read_ahead.pop_front().or_else(&mut *read);
    let key = next(read_ahead)?;
    if key != Key::Escape {
        return Some(key);
    }
    let Some(second) = next(read_ahead) else {
        return Some(Key::Escape);
    };
    if second != Key::Char('[') {
        read_ahead.push_front(second);
        return Some(Key::Escape);
    }
    match next(read_ahead) {
        Some(Key::Char('I')) => Some(Key::Focus(true)),
        Some(Key::Char('O')) => Some(Key::Focus(false)),
        third => {
            // Put back in the order they came in.
            if let Some(third) = third {
                read_ahead.push_front(third);
            }
            read_ahead.push_front(second);
            Some(Key::Escape)
        }
    }
}

/// Tells the terminal that the shift key with the mouse is its own again.
///
/// With every request for the mouse, and again when it gives the mouse back, notcurses
/// asks the terminal to send it the shift key as well (`CSI > 1 s`, XTSHIFTESCAPE). A
/// terminal that does as asked no longer selects text while shift is held, which is the
/// one way left to select any while a program has the mouse. This takes the request
/// back. A terminal that knows nothing of either request ignores both.
const SHIFT_IS_YOURS: &[u8] = b"\x1b[>0s";

/// Asks the terminal to tell when its window comes to the front and goes to the back, and
/// to stop telling.
const REPORT_FOCUS: &[u8] = b"\x1b[?1004h";
const KEEP_FOCUS_TO_YOURSELF: &[u8] = b"\x1b[?1004l";

/// Send the terminal a request of our own, past notcurses.
fn tell_the_terminal(request: &[u8]) {
    use std::io::Write;
    // The terminal itself, whatever the output of the program has been pointed at.
    if let Ok(mut terminal) = std::fs::OpenOptions::new().write(true).open("/dev/tty") {
        let _ = terminal.write_all(request);
    }
}

/// The key that types the character with this code. Synthesised keys lie above the Unicode
/// range, so they are not characters, and a control character is not text either.
fn typed(code: u32) -> Key {
    char::from_u32(code)
        .filter(|typed| !typed.is_control())
        .map_or(Key::Other, Key::Char)
}

/// Columns `text` takes on screen. Characters that sit on top of the one before them count
/// as nothing, where libc knows that they do.
pub fn columns(text: &str) -> usize {
    text.chars()
        .map(|ch| wcwidth(ch as libc::wchar_t).max(0) as usize)
        .sum()
}

/// `text` made fit to show in `width` columns: cut short with an ellipsis if it is longer,
/// and with anything that cannot be shown replaced. A control character becomes a space, so
/// that a line break in a title does not end the line on screen, and a character libc does
/// not know becomes a mark of its own: notcurses refuses those, and with them the rest of
/// the line.
pub fn fit(text: &str, width: usize) -> String {
    let mut shown = String::with_capacity(text.len());
    let mut used = 0;
    // How much of `shown` leaves a column free for the ellipsis.
    let mut cut = 0;
    for ch in text.chars() {
        let ch = match ch {
            ch if ch.is_control() => ' ',
            ch if wcwidth(ch as libc::wchar_t) < 0 => '\u{FFFD}',
            ch => ch,
        };
        let wide = wcwidth(ch as libc::wchar_t).max(0) as usize;
        if used + wide > width {
            shown.truncate(cut);
            if width > 0 {
                shown.push('…');
            }
            return shown;
        }
        shown.push(ch);
        used += wide;
        if used < width {
            cut = shown.len();
        }
    }
    shown
}

/// `text` made fit to show in `width` columns as [`fit`] does, but cut at its start where it
/// is too long: the end of a path tells more than its beginning.
pub fn fit_tail(text: &str, width: usize) -> String {
    let whole = fit(text, usize::MAX);
    if columns(&whole) <= width {
        return whole;
    }
    if width == 0 {
        return String::new();
    }
    // One column is the ellipsis. The rest are filled from the end backwards.
    let (mut used, mut from) = (0, whole.len());
    for (at, ch) in whole.char_indices().rev() {
        let wide = wcwidth(ch as libc::wchar_t).max(0) as usize;
        if used + wide >= width {
            break;
        }
        used += wide;
        from = at;
    }
    format!("…{}", &whole[from..])
}

/// Write `text` on `plane` from cell (`x`, `y`), one grapheme cluster at a time, until it ends
/// or the plane does. Returns the columns written. notcurses decides what a cluster is and how
/// wide it is, so wide and combined characters come out right. `before` is called ahead of
/// each cluster with the column it goes at, for whoever has colours to set that depend on it.
fn put_clusters(
    plane: *mut ffi::ncplane,
    x: u32,
    y: u32,
    text: &str,
    before: &mut dyn FnMut(u32),
) -> u32 {
    // A NUL would end the text early, so it is dropped: C strings cannot hold one.
    let text: Vec<u8> = text.bytes().filter(|&byte| byte != 0).chain([0]).collect();
    let mut rest = text.as_ptr();
    let mut column = x;
    // SAFETY: `rest` always points into `text`, at or before its terminating NUL: notcurses
    // reports how many bytes it took, and takes none at the NUL.
    unsafe {
        while *rest != 0 {
            before(column);
            let mut taken = 0;
            let columns =
                ffi::ncplane_putegc_yx(plane, y as i32, column as i32, rest.cast(), &mut taken);
            if columns < 0 || taken == 0 {
                break; // off the edge of the plane
            }
            column += columns as u32;
            rest = rest.add(taken);
        }
    }
    column - x
}

impl Drop for Term {
    fn drop(&mut self) {
        // SAFETY: `nc` came from notcurses_core_init and is stopped exactly once.
        unsafe { ffi::notcurses_stop(self.nc) };
        if self.mouse {
            // Giving the mouse back, notcurses asked for the shift key once more.
            tell_the_terminal(SHIFT_IS_YOURS);
            tell_the_terminal(KEEP_FOCUS_TO_YOURSELF);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a run of reports comes to: each is the key notcurses names it by, whether a
    /// button came up, and the cell.
    fn mouse_dids(reports: &[(u32, bool, i32, i32)]) -> Vec<Option<(MouseDid, u32, u32)>> {
        let mut held = None;
        let read = |&(id, released, x, y): &(u32, bool, i32, i32)| {
            mouse_did(id, released, x, y, &mut held).map(|mouse| (mouse.did, mouse.x, mouse.y))
        };
        reports.iter().map(read).collect()
    }

    #[test]
    fn a_button_goes_down_and_comes_up_where_the_mouse_is() {
        use MouseDid::{Down, Up};
        let (left, right) = (c_api::NCKEY_BUTTON1, c_api::NCKEY_BUTTON3);
        let dids = mouse_dids(&[
            (left, false, 9, 4),
            (left, true, 9, 4),
            (right, false, 0, 0),
            (right, true, 0, 0),
            (c_api::NCKEY_BUTTON2, false, 3, 3),
        ]);
        assert_eq!(
            dids,
            [
                Some((Down(Button::Left), 9, 4)),
                Some((Up(Button::Left), 9, 4)),
                Some((Down(Button::Right), 0, 0)),
                Some((Up(Button::Right), 0, 0)),
                Some((Down(Button::Middle), 3, 3)),
            ]
        );
    }

    #[test]
    fn a_button_that_goes_down_while_it_is_held_has_been_dragged() {
        use MouseDid::{Down, Dragged, Up};
        let left = c_api::NCKEY_BUTTON1;
        let dids = mouse_dids(&[
            (left, false, 9, 4),
            (left, false, 10, 4),
            // A terminal that reports by the pixel says this many times over for one cell.
            (left, false, 10, 4),
            (left, false, 10, 5),
            (left, true, 10, 5),
            // Let go and pressed again in the same place, it is a second click.
            (left, false, 10, 5),
            (left, true, 10, 5),
        ]);
        assert_eq!(
            dids,
            [
                Some((Down(Button::Left), 9, 4)),
                Some((Dragged(Button::Left), 10, 4)),
                None,
                Some((Dragged(Button::Left), 10, 5)),
                Some((Up(Button::Left), 10, 5)),
                Some((Down(Button::Left), 10, 5)),
                Some((Up(Button::Left), 10, 5)),
            ]
        );
    }

    #[test]
    fn the_wheel_is_told_by_its_steps_and_the_rest_is_left_out() {
        let dids = mouse_dids(&[
            (c_api::NCKEY_SCROLL_UP, false, 5, 2),
            (c_api::NCKEY_SCROLL_DOWN, false, 5, 2),
            (c_api::NCKEY_SCROLL_DOWN, true, 5, 2),
            // The mouse moving with nothing held, the wheel sideways, a fourth button.
            (c_api::NCKEY_MOTION, true, 6, 2),
            (c_api::NCKEY_BUTTON6, false, 6, 2),
            (c_api::NCKEY_BUTTON8, false, 6, 2),
            // A report from outside the terminal.
            (c_api::NCKEY_BUTTON1, false, -1, 2),
        ]);
        assert_eq!(
            dids,
            [
                Some((MouseDid::WheelUp, 5, 2)),
                Some((MouseDid::WheelDown, 5, 2)),
                None,
                None,
                None,
                None,
                None,
            ]
        );
    }

    /// What comes of these keys arriving in these goes: within one go the keys are all
    /// there at once, and between two the reader finds nothing more for the moment.
    fn keys_from(goes: &[&[Key]]) -> Vec<Key> {
        let mut read_ahead = VecDeque::new();
        let mut out = Vec::new();
        for go in goes {
            let mut waiting: VecDeque<Key> = go.iter().copied().collect();
            let mut read = || waiting.pop_front();
            while let Some(key) = next_key(&mut read, &mut read_ahead) {
                out.push(key);
            }
        }
        out.extend(read_ahead);
        out
    }

    #[test]
    fn three_keys_that_come_at_once_are_the_window_coming_to_the_front_or_going_back() {
        let (escape, bracket) = (Key::Escape, Key::Char('['));
        let front = [escape, bracket, Key::Char('I')];
        let back = [escape, bracket, Key::Char('O')];
        assert_eq!(keys_from(&[&front]), [Key::Focus(true)]);
        assert_eq!(keys_from(&[&back]), [Key::Focus(false)]);
        // Among other keys, and one right after the other.
        let mixed = [Key::Char('j'), escape, bracket, Key::Char('I'), Key::Enter];
        assert_eq!(
            keys_from(&[&mixed, &back, &front]),
            [
                Key::Char('j'),
                Key::Focus(true),
                Key::Enter,
                Key::Focus(false),
                Key::Focus(true)
            ]
        );
    }

    #[test]
    fn keys_that_only_begin_like_that_report_are_kept_as_they_came() {
        let (escape, bracket) = (Key::Escape, Key::Char('['));
        // Escape alone, as it is pressed to leave something.
        assert_eq!(keys_from(&[&[escape]]), [escape]);
        assert_eq!(keys_from(&[&[escape], &[escape]]), [escape, escape]);
        // Escape and then something else, each in its place.
        let other = [
            escape,
            Key::Char('q'),
            escape,
            bracket,
            Key::Char('x'),
            Key::Down,
        ];
        assert_eq!(keys_from(&[&other]), other);
        let cut_short = [escape, bracket];
        assert_eq!(keys_from(&[&cut_short]), cut_short);
        // Typed one after another, they are three keys: a person is not that quick.
        let typed: [&[Key]; 3] = [&[escape], &[bracket], &[Key::Char('I')]];
        assert_eq!(keys_from(&typed), [escape, bracket, Key::Char('I')]);
        // Two escapes and then the report.
        let twice = [escape, escape, bracket, Key::Char('O')];
        assert_eq!(keys_from(&[&twice]), [escape, Key::Focus(false)]);
    }

    #[test]
    fn best_blitter_is_the_densest_detected() {
        let mut caps = Caps {
            rgb: true,
            quadrants: false,
            sextants: false,
            octants: false,
        };
        assert_eq!(caps.best(), Blitter::Half);
        caps.quadrants = true;
        caps.sextants = true;
        assert_eq!(caps.best(), Blitter::Sextant);
        caps.octants = true;
        assert_eq!(caps.best(), Blitter::Octant);
    }

    #[test]
    fn half_blocks_are_always_supported() {
        let caps = Caps {
            rgb: false,
            quadrants: false,
            sextants: false,
            octants: false,
        };
        assert!(caps.supports(Blitter::Half));
        assert!(!caps.supports(Blitter::Sextant));
    }

    #[test]
    fn text_that_fits_is_left_as_it_is() {
        assert_eq!(fit("Voodoo People", 13), "Voodoo People");
        assert_eq!(fit("Voodoo People", 80), "Voodoo People");
        assert_eq!(fit("", 5), "");
        assert_eq!(fit("", 0), "");
    }

    #[test]
    fn text_that_is_too_long_ends_in_an_ellipsis() {
        assert_eq!(fit("Voodoo People", 12), "Voodoo Peop…");
        assert_eq!(fit("Voodoo People", 7), "Voodoo…");
        assert_eq!(fit("Voodoo People", 1), "…");
        assert_eq!(fit("Voodoo People", 0), "");
        for width in 0..20 {
            assert!(fit("Voodoo People", width).chars().count() <= width);
        }
    }

    #[test]
    fn a_path_that_is_too_long_keeps_its_end() {
        assert_eq!(fit_tail("~/Music/album", 13), "~/Music/album");
        assert_eq!(fit_tail("~/Music/album", 12), "…Music/album");
        assert_eq!(fit_tail("~/Music/album", 6), "…album");
        assert_eq!(fit_tail("~/Music/album", 1), "…");
        assert_eq!(fit_tail("~/Music/album", 0), "");
        assert_eq!(fit_tail("", 4), "");
        assert_eq!(fit_tail("a\nb", 3), "a b");
        for width in 0..20 {
            assert!(fit_tail("~/Music/album", width).chars().count() <= width);
        }
    }

    #[test]
    fn a_line_break_in_a_title_does_not_break_the_line() {
        assert_eq!(fit("two\nlines\there", 40), "two lines here");
        assert_eq!(fit("bell\u{7}", 40), "bell ");
        assert_eq!(fit("\u{1b}[31mred", 40), " [31mred");
    }

    #[test]
    fn columns_are_counted_one_for_each_plain_letter() {
        assert_eq!(columns(""), 0);
        assert_eq!(columns("4:06"), 4);
        assert_eq!(columns(" vol 100 "), 9);
    }

    #[test]
    fn only_keys_that_type_something_are_characters() {
        assert_eq!(typed('a' as u32), Key::Char('a'));
        assert_eq!(typed('+' as u32), Key::Char('+'));
        assert_eq!(typed(' ' as u32), Key::Char(' '));
        assert_eq!(typed('é' as u32), Key::Char('é'));
        // Control characters, and the keys notcurses makes up above the Unicode range.
        assert_eq!(typed(0x15), Key::Other);
        assert_eq!(typed(0x7f), Key::Other);
        assert_eq!(typed(c_api::NCKEY_ENTER), Key::Other);
        assert_eq!(typed(0xD800), Key::Other);
    }

    #[test]
    fn denser_blitters_order_after_coarser_ones() {
        assert!(Blitter::Half < Blitter::Quadrant);
        assert!(Blitter::Sextant < Blitter::Octant);
    }
}
