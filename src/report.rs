//! Progress reporting.
//!
//! Colours encode cache state, not activity: a dim `◈` means "nothing was
//! compiled here", which is the whole point of a cache-first build.

use std::{
    env,
    io::{self, IsTerminal, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const BAR_WIDTH: usize = 20;
const TICK_MS: u64 = 120;
const SPINNER_UNICODE: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SPINNER_ASCII: &[&str] = &["|", "/", "-", "\\"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verbosity {
    Quiet,
    Normal,
    Verbose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Cached,
    Compiling,
    Checking,
    Downloading,
    Resolving,
    Running,
    Done,
}

impl State {
    fn glyph(self, ascii: bool) -> &'static str {
        match (self, ascii) {
            (State::Cached, false) => "◈",
            (State::Cached, true) => "+",
            (State::Compiling, false) => "↻",
            (State::Compiling, true) => "*",
            (State::Checking, false) => "◇",
            (State::Checking, true) => "?",
            (State::Downloading, false) => "⇩",
            (State::Downloading, true) => "v",
            (State::Resolving, false) => "≈",
            (State::Resolving, true) => "~",
            (State::Running, false) => "▶",
            (State::Running, true) => ">",
            (State::Done, false) => "✓",
            (State::Done, true) => "ok",
        }
    }

    fn ansi(self) -> &'static str {
        match self {
            State::Cached => "2",
            State::Compiling => "1;33",
            State::Checking => "1;34",
            State::Downloading => "35",
            State::Resolving => "36",
            State::Running => "1;36",
            State::Done => "1;32",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Count {
    Cached,
    Compiled,
    Fetched,
}

#[derive(Debug, Default, Clone, Copy)]
struct Counts {
    cached: usize,
    compiled: usize,
    fetched: usize,
}

struct Inner {
    start: Instant,
    verbosity: Verbosity,
    tty: bool,
    color: bool,
    ascii: bool,
    phase: String,
    phase_start: Option<Instant>,
    timings: Vec<(String, Duration)>,
    done: usize,
    total: usize,
    state: State,
    label: String,
    counts: Counts,
    live: bool,
    last_width: usize,
    last_plain: Option<String>,
    active: bool,
    tick: usize,
}

/// Stops the ticker when the last `Reporter` handle is dropped.
struct Ticker {
    stop: AtomicBool,
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Shared reporter: clone it to hand it to the fetcher, build executor, etc.
#[derive(Clone)]
pub struct Reporter {
    inner: Arc<Mutex<Inner>>,
    ticker: Arc<Ticker>,
}

impl Reporter {
    pub fn new(verbosity: Verbosity) -> Self {
        let tty = io::stderr().is_terminal();
        let color = color_enabled(tty);
        if color {
            enable_windows_ansi();
        }
        let ascii = env::var("UPDRAFT_UI").ok().as_deref() == Some("ascii")
            || env::var("TERM").ok().as_deref() == Some("dumb");
        let inner = Arc::new(Mutex::new(Inner {
            start: Instant::now(),
            verbosity,
            tty,
            color,
            ascii,
            phase: String::new(),
            phase_start: None,
            timings: Vec::new(),
            done: 0,
            total: 0,
            state: State::Resolving,
            label: String::new(),
            counts: Counts::default(),
            live: false,
            last_width: 0,
            last_plain: None,
            active: false,
            tick: 0,
        }));
        let ticker = Arc::new(Ticker {
            stop: AtomicBool::new(false),
        });
        if verbosity != Verbosity::Quiet {
            let worker_inner = Arc::clone(&inner);
            let worker_ticker = Arc::clone(&ticker);
            let interval = env::var("UPDRAFT_PROGRESS_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(TICK_MS)
                .max(20);
            let _ = std::thread::Builder::new()
                .name("updraft-progress".to_owned())
                .spawn(move || {
                    loop {
                        std::thread::sleep(Duration::from_millis(interval));
                        if worker_ticker.stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let mut inner = worker_inner.lock().unwrap();
                        inner.tick();
                    }
                });
        }
        Self { inner, ticker }
    }

    /// Opens a timed phase. The elapsed time is printed in the final receipt.
    pub fn begin_phase(&self, name: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.end_phase();
        inner.phase = name.to_owned();
        inner.phase_start = Some(Instant::now());
    }

    pub fn end_phase(&self) {
        self.inner.lock().unwrap().end_phase();
    }

    /// Updates the live status line. `done`/`total` are ignored when `total`
    /// is zero.
    pub fn status(&self, phase: &str, state: State, label: &str, done: usize, total: usize) {
        let mut inner = self.inner.lock().unwrap();
        if inner.verbosity == Verbosity::Quiet {
            return;
        }
        inner.phase = phase.to_owned();
        inner.state = state;
        inner.label = label.to_owned();
        inner.done = done;
        inner.total = total;
        inner.active = true;
        let plain = inner.render_plain();
        if inner.tty {
            let line = inner.render_live();
            if inner.color {
                eprint!("\r\x1b[2K{line}");
            } else {
                eprint!("\r{}\r{line}", " ".repeat(inner.last_width));
            }
            inner.last_width = visible_len(&line);
            let _ = io::stderr().flush();
            inner.live = true;
        } else if inner.last_plain.as_deref() != Some(plain.as_str()) {
            eprintln!("{plain}");
            inner.last_plain = Some(plain);
        }
    }

    pub fn increment(&self, what: Count) {
        self.increment_by(what, 1);
    }

    pub fn increment_by(&self, what: Count, amount: usize) {
        let mut inner = self.inner.lock().unwrap();
        match what {
            Count::Cached => inner.counts.cached += amount,
            Count::Compiled => inner.counts.compiled += amount,
            Count::Fetched => inner.counts.fetched += amount,
        }
    }

    /// Informational line (binary paths, GC summaries). Always on stderr.
    pub fn info(&self, message: &str) {
        let mut inner = self.inner.lock().unwrap();
        clear_live(&mut inner);
        if inner.verbosity != Verbosity::Quiet {
            eprintln!("{message}");
        }
    }

    /// Only printed with `-v` (or `UPDRAFT_DEBUG`).
    pub fn detail(&self, message: &str) {
        let mut inner = self.inner.lock().unwrap();
        clear_live(&mut inner);
        if inner.verbosity == Verbosity::Verbose || env::var_os("UPDRAFT_DEBUG").is_some() {
            let text = if inner.color {
                format!("\x1b[2m{message}\x1b[0m")
            } else {
                message.to_owned()
            };
            eprintln!("{text}");
        }
    }

    /// Commits the live line so output from a child process can follow it.
    pub fn newline(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.active = false;
        if inner.tty && inner.live {
            eprintln!();
            inner.live = false;
            inner.last_width = 0;
        }
    }

    /// Clears the live line and prints the final receipt.
    pub fn finish(&self, context: &str) {
        let mut inner = self.inner.lock().unwrap();
        clear_live(&mut inner);
        inner.active = false;
        inner.end_phase();
        if inner.verbosity == Verbosity::Quiet {
            return;
        }
        let elapsed = inner.start.elapsed();
        let paint = |text: &str, code: &str| {
            if inner.color {
                format!("\x1b[{code}m{text}\x1b[0m")
            } else {
                text.to_owned()
            }
        };
        let corner = if inner.ascii { "+" } else { "╭" };
        let end = if inner.ascii { "+" } else { "╰" };
        let rule = if inner.ascii { '-' } else { '─' };
        let side = if inner.ascii { "|" } else { "│" };
        let title = format!(
            "{} updraft · finished in {} · {}",
            State::Done.glyph(inner.ascii),
            fmt_duration(elapsed),
            context
        );
        let head = format!(
            "  {corner}{rule} {} {}",
            paint(&title, State::Done.ansi()),
            rule.to_string()
                .repeat(56usize.saturating_sub(title.chars().count()))
        );

        let cached = format!(
            "{} {} cached",
            paint(State::Cached.glyph(inner.ascii), State::Cached.ansi()),
            paint(&inner.counts.cached.to_string(), State::Cached.ansi())
        );
        let compiled = format!(
            "{} {} compiled",
            paint(State::Compiling.glyph(inner.ascii), State::Compiling.ansi()),
            paint(&inner.counts.compiled.to_string(), State::Compiling.ansi())
        );
        let fetched = format!(
            "{} {} fetched",
            paint(
                State::Downloading.glyph(inner.ascii),
                State::Downloading.ansi()
            ),
            paint(&inner.counts.fetched.to_string(), State::Downloading.ansi())
        );
        let counts = format!("  {side}  {cached}   ·   {compiled}   ·   {fetched}");

        let phases: Vec<String> = inner
            .timings
            .iter()
            .map(|(name, time)| format!("{name} {}", fmt_duration(*time)))
            .collect();
        let phases = paint(&phases.join("  ·  "), "2");
        let timing = format!("  {side}  {phases}");
        let bottom = format!("  {end}{}", rule.to_string().repeat(59));

        eprintln!("{}", head);
        if inner.counts.cached + inner.counts.compiled + inner.counts.fetched > 0 {
            eprintln!("{counts}");
        }
        if !inner.timings.is_empty() {
            eprintln!("{timing}");
        }
        eprintln!("{bottom}");
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.lock() {
            clear_live(&mut inner);
        }
    }
}

fn clear_live(inner: &mut Inner) {
    if inner.tty && inner.live {
        if inner.color {
            eprint!("\r\x1b[2K");
        } else {
            eprint!("\r{}\r", " ".repeat(inner.last_width));
        }
        inner.live = false;
        inner.last_width = 0;
    }
}

/// Number of terminal columns occupied by `text`, ignoring ANSI SGR sequences.
fn visible_len(text: &str) -> usize {
    let mut len = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            len += 1;
        }
    }
    len
}

fn truncate_label(label: &str, max: usize) -> String {
    if label.chars().count() <= max {
        return label.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let prefix: String = label.chars().take(max - 1).collect();
    format!("{prefix}…")
}

/// Width of stderr in columns, falling back to `COLUMNS` or 80.
fn terminal_width() -> usize {
    #[cfg(unix)]
    {
        use std::os::raw::{c_int, c_ulong};

        #[repr(C)]
        struct Winsize {
            ws_row: u16,
            ws_col: u16,
            ws_xpixel: u16,
            ws_ypixel: u16,
        }
        #[cfg(target_os = "linux")]
        const TIOCGWINSZ: c_ulong = 0x5413;
        #[cfg(any(
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        ))]
        const TIOCGWINSZ: c_ulong = 0x4008_7468;
        #[cfg(not(any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        )))]
        const TIOCGWINSZ: c_ulong = 0x5413;
        unsafe extern "C" {
            fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        }
        let mut size = Winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: `TIOCGWINSZ` writes a `Winsize` struct to the pointer passed
        // for stderr (fd 2), which is valid for the duration of the call.
        if unsafe { ioctl(2, TIOCGWINSZ, &mut size) } == 0 && size.ws_col > 0 {
            return size.ws_col as usize;
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_ERROR_HANDLE,
        };
        // SAFETY: `zeroed` is a valid `CONSOLE_SCREEN_BUFFER_INFO`, and the
        // handle comes from `GetStdHandle`.
        unsafe {
            let handle = GetStdHandle(STD_ERROR_HANDLE);
            let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
            if GetConsoleScreenBufferInfo(handle, &mut info) != 0 {
                let cols = info.srWindow.Right - info.srWindow.Left + 1;
                if cols > 0 {
                    return cols as usize;
                }
            }
        }
    }
    env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&cols| cols > 0)
        .unwrap_or(80)
}

impl Inner {
    /// Called by the progress thread.
    fn tick(&mut self) {
        if !self.active || self.verbosity == Verbosity::Quiet {
            return;
        }
        self.tick += 1;
        if self.tty {
            if self.live {
                let line = self.render_live();
                if self.color {
                    eprint!("\r\x1b[2K{line}");
                } else {
                    eprint!("\r{}\r{line}", " ".repeat(self.last_width));
                }
                self.last_width = visible_len(&line);
                let _ = io::stderr().flush();
            }
        } else if self.tick.is_multiple_of(16) {
            eprintln!(
                "{}  {}",
                self.render_plain(),
                fmt_duration(self.start.elapsed())
            );
        }
    }

    fn end_phase(&mut self) {
        if let Some(start) = self.phase_start.take()
            && !self.phase.is_empty()
        {
            self.timings.push((self.phase.clone(), start.elapsed()));
        }
    }

    fn bar(&self, width: usize) -> String {
        let filled = self
            .done
            .saturating_mul(width)
            .checked_div(self.total)
            .unwrap_or(0)
            .min(width);
        let (full, empty) = if self.ascii {
            ('=', '-')
        } else {
            ('█', '░')
        };
        let filled_bar = full.to_string().repeat(filled);
        let empty_bar = empty.to_string().repeat(width - filled);
        if self.color {
            format!("\x1b[36m{filled_bar}\x1b[2m{empty_bar}\x1b[0m")
        } else {
            format!("{filled_bar}{empty_bar}")
        }
    }

    fn render_live(&self) -> String {
        self.render_live_with_width(terminal_width())
    }

    /// Renders the live line so that its visible width never exceeds `width`,
    /// preventing terminal wrap from leaving stale rows behind on each update.
    fn render_live_with_width(&self, width: usize) -> String {
        let max = width.saturating_sub(1).max(20);
        let build = |label: &str, bar_width: usize| {
            let paint = |text: &str, code: &str| {
                if self.color {
                    format!("\x1b[{code}m{text}\x1b[0m")
                } else {
                    text.to_owned()
                }
            };
            let arrow = paint(if self.ascii { ">" } else { "↗" }, "1;36");
            let phase = paint(&format!("{:<6}", self.phase), "2");
            let state = paint(self.state.glyph(self.ascii), self.state.ansi());
            let label = paint(label, self.state.ansi());
            let frames = if self.ascii {
                SPINNER_ASCII
            } else {
                SPINNER_UNICODE
            };
            let spinner = paint(frames[self.tick % frames.len()], "2");
            let elapsed = paint(&fmt_duration(self.start.elapsed()), "2");
            if self.total == 0 {
                format!("  {arrow}  {phase}  {state} {label}   {spinner} {elapsed}")
            } else {
                let count = paint(&format!("{}/{}", self.done, self.total), "1");
                format!(
                    "  {arrow}  {phase}  {}  {count}  {state} {label}   {spinner} {elapsed}",
                    self.bar(bar_width)
                )
            }
        };

        let full = build(&self.label, BAR_WIDTH);
        if visible_len(&full) <= max {
            return full;
        }
        let overhead = visible_len(&full).saturating_sub(self.label.chars().count());
        let label = truncate_label(&self.label, max.saturating_sub(overhead));
        let shortened = build(&label, BAR_WIDTH);
        if visible_len(&shortened) <= max {
            return shortened;
        }
        let bar_width = BAR_WIDTH.saturating_sub(visible_len(&shortened) - max);
        build(&label, bar_width)
    }

    fn render_plain(&self) -> String {
        let state = self.state.glyph(self.ascii);
        if self.total == 0 {
            format!("  {state} {}", self.label)
        } else {
            format!("  {state} {}  [{}/{}]", self.label, self.done, self.total)
        }
    }
}

pub fn fmt_duration(duration: Duration) -> String {
    if duration.as_secs() < 60 {
        format!("{:.2}s", duration.as_secs_f64())
    } else {
        let secs = duration.as_secs();
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

fn color_enabled(tty: bool) -> bool {
    if env::var_os("NO_COLOR").is_some() {
        return false;
    }
    match env::var("UPDRAFT_COLOR").ok().as_deref() {
        Some("always") | Some("1") | Some("true") => true,
        Some("never") | Some("0") | Some("false") => false,
        _ => tty,
    }
}

#[cfg(windows)]
fn enable_windows_ansi() {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE,
        SetConsoleMode,
    };
    unsafe {
        let handle = GetStdHandle(STD_ERROR_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(handle, &mut mode) != 0 {
            SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
}

#[cfg(not(windows))]
fn enable_windows_ansi() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(fmt_duration(Duration::from_millis(430)), "0.43s");
        assert_eq!(fmt_duration(Duration::from_secs(62)), "1m 2s");
    }

    #[test]
    fn ascii_glyphs_are_single_tokens() {
        assert_eq!(State::Done.glyph(true), "ok");
        assert_eq!(State::Cached.glyph(true), "+");
    }

    #[test]
    fn live_line_refreshes_with_the_ticker() {
        let reporter = Reporter::new(Verbosity::Normal);
        let mut inner = reporter.inner.lock().unwrap();
        inner.phase = "build".to_owned();
        inner.state = State::Compiling;
        inner.label = "syn v2.0.90".to_owned();
        inner.done = 3;
        inner.total = 10;
        inner.active = true;
        let first = inner.render_live();
        inner.tick += 1;
        let second = inner.render_live();
        assert_ne!(first, second, "the spinner/elapsed time must change");
        assert!(first.contains("3/10") && second.contains("3/10"));
    }

    #[test]
    fn live_line_fits_in_the_terminal_width() {
        let reporter = Reporter::new(Verbosity::Normal);
        let mut inner = reporter.inner.lock().unwrap();
        inner.phase = "build".to_owned();
        inner.state = State::Compiling;
        inner.label = "a-very-long-crate-name v1.2.3 (with extra detail)".to_owned();
        inner.done = 3;
        inner.total = 10;
        inner.active = true;
        for color in [false, true] {
            inner.color = color;
            for width in [40, 60, 80, 120] {
                let line = inner.render_live_with_width(width);
                assert!(
                    visible_len(&line) < width,
                    "width {width}, color {color}: {line:?} (visible {})",
                    visible_len(&line)
                );
            }
        }
    }

    #[test]
    fn visible_len_ignores_ansi_codes() {
        assert_eq!(visible_len("\x1b[1;33mabc\x1b[0m"), 3);
        assert_eq!(truncate_label("abcdef", 4), "abc…");
        assert_eq!(truncate_label("abcdef", 0), "");
    }
}
