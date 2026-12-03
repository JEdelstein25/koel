//! How koel's commands print messages: to stdout, as PHP's artisan does (#239).
//!
//! Laravel Rust's `Console::info`, `success`, `step`, `warn`, `error` and `note` write to stderr,
//! but artisan's `$this->info()`, `$this->components->info()` and their siblings write to stdout,
//! where cron jobs and scripts capture them. Commands print through [`ArtisanOutput`] instead,
//! and `rust/clippy.toml` refuses the framework's methods everywhere else. [`ProgressBar`] is
//! Symfony's progress bar on the same stdout, as artisan draws it; prompts stay the framework's.
//!
//! Like Laravel's `OutputStyle`, the helper counts the newlines the last line ended with, so a
//! component block (`components_*`) starts after exactly one blank line however it was reached.
//! The count lives in the command's context, so write every stdout line through this trait:
//! `Console::line`, `markup` and `new_line` are refused too, because they would bypass it.

#![allow(clippy::disallowed_methods)]

use std::io::{IsTerminal, Write};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use laravel::console::{Console, escape_markup};
use laravel::context::{self, Context};
use regex::Regex;

/// `OutputStyle::$newLinesWritten`: how many newlines the last stdout write ended with, kept in
/// the command's context. `OutputStyle` starts at 1, so the first block gets one blank line above.
const NEW_LINES_WRITTEN: &str = "koel_console_new_lines_written";

fn new_lines_written() -> usize {
    Context::current()
        .and_then(|_| context::get_hidden(NEW_LINES_WRITTEN))
        .unwrap_or(1)
}

fn set_new_lines_written(count: usize) {
    if Context::current().is_some() {
        context::add_hidden(NEW_LINES_WRITTEN, count);
    }
}

/// Set when a [`ProgressBar`] frame was written as a whole line where Symfony leaves the line
/// open: the next `blank_line` is then the newline that ends it, already written.
const LINE_ENDED_EARLY: &str = "koel_console_line_ended_early";

fn take_line_ended_early() -> bool {
    Context::current().is_some_and(|_| {
        let ended = context::get_hidden::<bool>(LINE_ENDED_EARLY).unwrap_or(false);
        if ended {
            context::forget_hidden(LINE_ENDED_EARLY);
        }
        ended
    })
}

/// Artisan's ways of printing a message, each one line or block on stdout. Plain text is escaped;
/// only `markup_line` and `components_bullet_list` take markup. `-q` silences all of them, as it
/// silences artisan's.
pub trait ArtisanOutput {
    /// `$this->output->writeln($markup)`: one line of Laravel Rust markup, such as `<fg=red>x</>`.
    fn markup_line(&mut self, markup: impl AsRef<str>);

    /// `$this->line($text)`.
    fn plain_line(&mut self, text: impl AsRef<str>);

    /// One line written as given, terminal escape sequences included, as PHP writes text it
    /// formats itself, such as Collision's error report.
    fn raw_line(&mut self, text: impl AsRef<str>);

    /// `$this->newLine()`.
    fn blank_line(&mut self);

    /// `$this->info($text)`: green.
    fn info_line(&mut self, text: impl AsRef<str>) {
        self.markup_line(format!("<fg=green>{}</>", escape_markup(text)));
    }

    /// `$this->comment($text)`: yellow.
    fn comment_line(&mut self, text: impl AsRef<str>) {
        self.markup_line(format!("<fg=yellow>{}</>", escape_markup(text)));
    }

    /// `$this->warn($text)`: yellow.
    fn warn_line(&mut self, text: impl AsRef<str>) {
        self.markup_line(format!("<fg=yellow>{}</>", escape_markup(text)));
    }

    /// `$this->error($text)`: white on red.
    fn error_line(&mut self, text: impl AsRef<str>) {
        self.markup_line(format!("<fg=white;bg=red>{}</>", escape_markup(text)));
    }

    /// `$this->components->info($text)`: an `INFO` block.
    fn components_info(&mut self, text: impl AsRef<str>) {
        components_line(self, "INFO", "fg=white;bg=blue", text.as_ref());
    }

    /// `$this->components->success($text)`: a `SUCCESS` block.
    fn components_success(&mut self, text: impl AsRef<str>) {
        components_line(self, "SUCCESS", "fg=white;bg=green", text.as_ref());
    }

    /// `$this->components->warn($text)`: a `WARN` block.
    fn components_warn(&mut self, text: impl AsRef<str>) {
        components_line(self, "WARN", "fg=black;bg=yellow", text.as_ref());
    }

    /// `$this->components->error($text)`: an `ERROR` block.
    fn components_error(&mut self, text: impl AsRef<str>) {
        components_line(self, "ERROR", "fg=white;bg=red", text.as_ref());
    }

    /// `$this->components->twoColumnDetail($first, $second)`: both texts on one line, joined by
    /// gray dots across the terminal's width (at most 150 columns).
    fn components_two_column_detail(&mut self, first: impl AsRef<str>, second: impl AsRef<str>) {
        let mutate = |text: &str| relative_paths(no_punctuation(text));
        let (first, second) = (mutate(first.as_ref()), mutate(second.as_ref()));
        let dots = terminal_width()
            .min(150)
            .saturating_sub(first.chars().count() + second.chars().count() + 6);
        self.markup_line(format!(
            "  {} <fg=gray>{}</> {}  ",
            highlight_dynamic_content(&escape_markup(&first)),
            ".".repeat(dots),
            highlight_dynamic_content(&escape_markup(&second))
        ));
    }

    /// `$this->components->twoColumnDetail($first, $second)` with Symfony's `<info>`, `<comment>`
    /// and `<error>` tags in the texts, which artisan renders as green, yellow and white on red;
    /// any other `<` is literal. Like Laravel, it strips the first text's final punctuation only.
    fn components_two_column_detail_styled(&mut self, first: impl AsRef<str>, second: impl AsRef<str>) {
        let first = relative_paths(no_punctuation(first.as_ref()));
        let second = relative_paths(second.as_ref());
        let visible = |text: &str| SYMFONY_TAGS.replace_all(text, "").chars().count();
        let dots = terminal_width()
            .min(150)
            .saturating_sub(visible(&first) + visible(&second) + 6);
        self.markup_line(format!(
            "  {} <fg=gray>{}</> {}  ",
            symfony_markup(&first),
            ".".repeat(dots),
            symfony_markup(&second)
        ));
    }

    /// `$this->output->success($text)`: Symfony's `[OK]` block, one line padded to the terminal's
    /// width (at most 120 columns), after a blank line unless one was just written, and before
    /// one. Text longer than the line isn't wrapped as Symfony would wrap it.
    fn success_block(&mut self, text: impl AsRef<str>) {
        symfony_block(self, "OK", "fg=black;bg=green", text.as_ref());
    }

    /// `$this->output->warning($text)`: Symfony's `[WARNING]` block, laid out as `success_block`.
    fn warning_block(&mut self, text: impl AsRef<str>) {
        symfony_block(self, "WARNING", "fg=black;bg=yellow", text.as_ref());
    }

    /// `$this->output->error($text)`: Symfony's `[ERROR]` block, laid out as `success_block`.
    fn error_block(&mut self, text: impl AsRef<str>) {
        symfony_block(self, "ERROR", "fg=white;bg=red", text.as_ref());
    }

    /// `$this->components->alert($text)`: the text in capitals, centered on a yellow band three
    /// lines high across the terminal's width, after a blank line.
    fn components_alert(&mut self, text: impl AsRef<str>) {
        let text = relative_paths(&punctuation(text.as_ref())).to_uppercase();
        let width = terminal_width();
        let left = width.saturating_sub(text.chars().count()) / 2;
        let right = width.saturating_sub(text.chars().count() + left);
        let band = " ".repeat(width);

        self.blank_line();
        self.markup_line(format!("<fg=black;bg=yellow>{band}</>"));
        self.markup_line(format!(
            "<fg=black;bg=yellow>{}{}{}</>",
            " ".repeat(left),
            highlight_dynamic_content(&escape_markup(&text)),
            " ".repeat(right)
        ));
        self.markup_line(format!("<fg=black;bg=yellow>{band}</>"));
    }

    /// `$this->components->task($description, $task)`: the description, gray dots across the
    /// terminal's width (at most 150 columns), the task's run time (`None` for a task without a
    /// closure) and its result. Laravel writes the description before the task runs; Laravel
    /// Rust's console has no unended write, so the line is written once the task has finished.
    fn components_task(&mut self, description: impl AsRef<str>, run_time: Option<Duration>, result: TaskResult) {
        let description = relative_paths(no_punctuation(description.as_ref()));
        let run_time = run_time
            .map(|run_time| format!(" {}", run_time_for_humans(run_time)))
            .unwrap_or_default();
        let dots = terminal_width()
            .min(150)
            .saturating_sub(description.chars().count() + run_time.chars().count() + 10);
        let result = match result {
            TaskResult::Success => "<fg=green;options=bold>DONE</>",
            TaskResult::Failure => "<fg=red;options=bold>FAIL</>",
            TaskResult::Skipped => "<fg=yellow;options=bold>SKIPPED</>",
        };

        self.markup_line(format!(
            "  {} <fg=gray>{}</><fg=gray>{run_time}</> {result}",
            highlight_dynamic_content(&escape_markup(&description)),
            ".".repeat(dots)
        ));
    }

    /// `$this->components->bulletList($markup)`: one gray `⇂` line per item.
    fn components_bullet_list<I, S>(&mut self, items: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for item in items {
            let item = relative_paths(&highlight_dynamic_content(no_punctuation(item.as_ref())));
            self.markup_line(format!("  <fg=gray>⇂ {item}</>  "));
        }
    }
}

impl ArtisanOutput for Console {
    fn markup_line(&mut self, markup: impl AsRef<str>) {
        let markup = markup.as_ref();
        take_line_ended_early();
        self.markup(markup);
        set_new_lines_written(trailing_newlines(markup) + 1);
    }

    fn plain_line(&mut self, text: impl AsRef<str>) {
        self.markup_line(escape_markup(text));
    }

    fn raw_line(&mut self, text: impl AsRef<str>) {
        let text = text.as_ref();
        take_line_ended_early();
        self.line(text);
        set_new_lines_written(trailing_newlines(text) + 1);
    }

    fn blank_line(&mut self) {
        if !take_line_ended_early() {
            self.new_line();
        }
        set_new_lines_written(new_lines_written() + 1);
    }
}

/// Laravel's `Line` component: a blank line above unless the output already ends with one, two
/// spaces, the title on its color, the text, two spaces, and a blank line below.
fn components_line(output: &mut (impl ArtisanOutput + ?Sized), title: &str, style: &str, text: &str) {
    let margin_top = 2usize.saturating_sub(new_lines_written());
    for _ in 0..margin_top {
        output.blank_line();
    }

    let text = relative_paths(&highlight_dynamic_content(&punctuation(&escape_markup(text))));
    output.markup_line(format!("  <{style}> {title} </> {text}  "));
    output.blank_line();
}

/// `SymfonyStyle::block` with padding, for one line of text.
fn symfony_block(output: &mut (impl ArtisanOutput + ?Sized), kind: &str, style: &str, text: &str) {
    for _ in 0..2usize.saturating_sub(new_lines_written()) {
        output.blank_line();
    }

    let line = format!(" [{kind}] {text}");
    let padding = terminal_width().min(120).saturating_sub(line.chars().count());
    output.markup_line(format!("<{style}>{}{}</>", escape_markup(&line), " ".repeat(padding)));
    output.blank_line();
}

/// Laravel's `TaskResult`: how a `components_task` line ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskResult {
    Success,
    Failure,
    Skipped,
}

/// `InteractsWithTime::runTimeForHumans`: milliseconds with two decimals up to a second, then
/// Carbon's short `forHumans` of the whole hours, minutes and seconds, such as `1m 5s`.
fn run_time_for_humans(run_time: Duration) -> String {
    let milliseconds = run_time.as_secs_f64() * 1000.0;
    if milliseconds <= 1000.0 {
        return format!("{milliseconds:.2}ms");
    }

    let seconds = run_time.as_secs();
    [(seconds / 3600, "h"), (seconds / 60 % 60, "m"), (seconds % 60, "s")]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, unit)| format!("{count}{unit}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn trailing_newlines(text: &str) -> usize {
    text.len() - text.trim_end_matches('\n').len()
}

/// `EnsurePunctuation`.
fn punctuation(text: &str) -> String {
    if text.ends_with(['.', '?', '!', ':']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

/// `EnsureNoPunctuation`.
fn no_punctuation(text: &str) -> &str {
    text.strip_suffix(['.', '?', '!', ':']).unwrap_or(text)
}

/// `EnsureDynamicContentIsHighlighted`: `[...]` in bold.
fn highlight_dynamic_content(text: &str) -> String {
    static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]+)\]").expect("a valid pattern"));

    BRACKETS.replace_all(text, "<options=bold>[$1]</>").into_owned()
}

static SYMFONY_TAGS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"</?(info|comment|error)>").expect("a valid pattern"));

/// Text with Symfony's `<info>`, `<comment>` and `<error>` tags as Laravel Rust markup, with
/// `[...]` in bold, as `EnsureDynamicContentIsHighlighted` and Symfony's formatter render it.
fn symfony_markup(text: &str) -> String {
    // The tags as `escape_markup` leaves them.
    static ESCAPED_TAGS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\\<(/)?(info|comment|error)>").expect("a valid pattern"));
    let escaped = highlight_dynamic_content(&escape_markup(text));

    ESCAPED_TAGS
        .replace_all(&escaped, |captures: &regex::Captures<'_>| {
            if captures.get(1).is_some() {
                "</>".to_owned()
            } else {
                match &captures[2] {
                    "info" => "<fg=green>",
                    "comment" => "<fg=yellow>",
                    _ => "<fg=white;bg=red>",
                }
                .to_owned()
            }
        })
        .into_owned()
}

/// `EnsureRelativePaths`: paths under PHP's `base_path()`, the repository root (the Rust app's
/// base path is `rust/`; see `helpers::public_path`), are shown relative to it.
fn relative_paths(text: &str) -> String {
    let Ok(base) = std::fs::canonicalize(laravel::config().app.base_path.join("..")) else {
        return text.to_owned();
    };

    text.replace(&format!("{}/", base.to_string_lossy()), "")
}

/// Symfony's `ProgressBar` as `new ProgressBar($this->output, $max)` draws it on artisan's stdout,
/// in the normal format (` 3/10 [========>-------------------]  30%`), without `start()` or
/// `finish()`, as koel:scan uses it. Like Symfony, it draws the first step, the last, and each
/// tenth of the way at most 25 times a second (or after a second without drawing), nothing with
/// `-q` or a `max` of 0. On a terminal it redraws its line; otherwise each frame starts a new line
/// and the last one stays open until the next `blank_line`, as Symfony's does.
///
/// [`set_message_format`](ProgressBar::set_message_format) switches to the custom format
/// ` %current%/%max% [%bar%] %message%` that koel:fetch-mbids sets, whose `set_message` and
/// `display` then show each entity's name as it is looked up.
#[derive(Debug)]
pub struct ProgressBar {
    max: u64,
    step: u64,
    previous: Option<String>,
    last_write: Option<Instant>,
    /// PHP's `setMessage`, which the custom format's `%message%` shows.
    message: String,
    /// Whether the frame uses the custom message format instead of the normal one.
    message_format: bool,
    /// Symfony's `$barWidth`, which the custom format shrinks for good when a frame's line would
    /// not fit the terminal's width.
    bar_width: u64,
}

impl ProgressBar {
    const WIDTH: u64 = 28;

    pub const fn new(max: u64) -> Self {
        Self {
            max,
            step: 0,
            previous: None,
            last_write: None,
            message: String::new(),
            message_format: false,
            bar_width: Self::WIDTH,
        }
    }

    /// PHP's `setFormat(' %current%/%max% [%bar%] %message%')`: the frame shows a message in the
    /// percent's place, which [`set_message`](Self::set_message) fills.
    pub fn set_message_format(&mut self) {
        self.message_format = true;
    }

    /// PHP's `setMessage($message)`.
    pub fn set_message(&mut self, message: impl Into<String>) {
        self.message = message.into();
    }

    /// Symfony's `advance($steps)`.
    pub fn advance(&mut self, console: &mut Console, steps: u64) {
        if self.max == 0 {
            return;
        }

        let step = self.step + steps;
        self.max = self.max.max(step);
        #[allow(clippy::cast_precision_loss)]
        let period = |step: u64| (step as f64 / (self.max as f64 / 10.0)) as u64;
        let changed = period(self.step) != period(step);
        self.step = step;
        let since = self.last_write.map_or(Duration::MAX, |last| last.elapsed());

        if step == self.max || (since >= Duration::from_millis(40) && (changed || since >= Duration::from_secs(1))) {
            self.display(console);
        }
    }

    /// Symfony's `finish()`: complete the bar and show it. The empty-message frame the command
    /// displays first already shows the final step, so an identical frame isn't written again.
    pub fn finish(&mut self, console: &mut Console) {
        self.step = self.max;
        self.display(console);
    }

    fn frame(&mut self) -> String {
        if self.message_format {
            return self.message_frame();
        }

        // PHP's float arithmetic, so the bar and percentage round down the same way.
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let percent = (self.step as f64 / self.max as f64 * 100.0).floor() as u64;
        let complete = self.complete_at(self.bar_width);
        let width = self.max.to_string().len();

        format!(
            " {:>width$}/{} [{bar}] {percent:>3}%",
            self.step,
            self.max,
            bar = self.bar(complete)
        )
    }

    /// The ` %current%/%max% [%bar%] %message%` frame. Symfony pads the current count to the max's
    /// width, or to 4 when the max is 0, which it keeps as no max at all (`%max%` then shows 0),
    /// and shrinks the bar for good when the line would not fit the terminal's width.
    fn message_frame(&mut self) -> String {
        let mut frame = self.message_frame_at(self.bar_width);
        let lines_width = frame.chars().count();
        let terminal = terminal_width();
        if lines_width > terminal {
            self.bar_width = 1.max((self.bar_width + terminal as u64).saturating_sub(lines_width as u64));
            frame = self.message_frame_at(self.bar_width);
        }

        frame
    }

    fn message_frame_at(&self, bar_width: u64) -> String {
        let bar = self.bar(self.complete_at(bar_width));
        if self.max == 0 {
            return format!(" {:>4}/0 [{bar}] {}", self.step, self.message);
        }
        let width = self.max.to_string().len();

        format!(" {:>width$}/{} [{bar}] {}", self.step, self.max, self.message)
    }

    /// PHP's float arithmetic, so the bar and percentage round down the same way. A `max` of 0
    /// divides by zero into NaN, which casts to 0, the bar's first slot as Symfony leaves it.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn complete_at(&self, bar_width: u64) -> u64 {
        ((self.step as f64 / self.max as f64) * bar_width as f64).floor() as u64
    }

    fn bar(&self, complete: u64) -> String {
        let mut bar = "=".repeat(complete as usize);
        if complete < self.bar_width {
            bar.push('>');
            bar.push_str(&"-".repeat((self.bar_width - complete - 1) as usize));
        }

        bar
    }

    /// Symfony's `display()`: draw the frame when it changed. Made public for the commands that
    /// draw the message they just set.
    pub fn display(&mut self, console: &mut Console) {
        if console.is_quiet() {
            return;
        }

        let frame = self.frame();
        if self.previous.as_ref() == Some(&frame) {
            return;
        }
        let first = self.previous.replace(frame.clone()).is_none();
        self.last_write = Some(Instant::now());

        // Symfony overwrites only on a decorated stdout. Laravel Rust's console has no unended
        // write, so a terminal gets the frame directly, the way Symfony's `Cursor` redraws it.
        // `is_interactive` keeps a test's captured console out of it.
        if console.is_interactive() && stdout_is_decorated() {
            take_line_ended_early();
            let mut stdout = std::io::stdout().lock();
            let redraw = if first { "" } else { "\x1b[1G\x1b[2K" };
            let _ = write!(stdout, "{redraw}{frame}").and_then(|()| stdout.flush());
        } else {
            console.markup(escape_markup(&frame));
            if Context::current().is_some() {
                context::add_hidden(LINE_ENDED_EARLY, true);
            }
        }
        set_new_lines_written(0);
    }
}

/// Symfony's `Terminal::getWidth()`: `COLUMNS`, else the width `stty` reports for the terminal
/// on stdin, else 80.
fn terminal_width() -> usize {
    if let Ok(columns) = std::env::var("COLUMNS") {
        return columns.trim().parse().unwrap_or(0);
    }

    std::process::Command::new("stty")
        .arg("size")
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .and_then(|output| {
            String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .nth(1)
                .and_then(|columns| columns.parse().ok())
        })
        .filter(|columns| *columns > 0)
        .unwrap_or(80)
}

/// Symfony's `StreamOutput::hasColorSupport()` for stdout on Linux, which decides whether its
/// progress bar redraws its line.
fn stdout_is_decorated() -> bool {
    static TERMINALS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^((screen|xterm|vt100|vt220|putty|rxvt|ansi|cygwin|linux).*)|(.*-256(color)?(-bce)?)$")
            .expect("a valid pattern")
    });
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let term = std::env::var("TERM").unwrap_or_default();

    if set("NO_COLOR") {
        false
    } else if set("FORCE_COLOR") {
        true
    } else if !std::io::stdout().is_terminal() {
        false
    } else if std::env::var("TERM_PROGRAM").is_ok_and(|program| program == "Hyper")
        || std::env::var_os("COLORTERM").is_some()
        || std::env::var_os("ANSICON").is_some()
        || std::env::var("ConEmuANSI").is_ok_and(|value| value == "ON")
    {
        true
    } else {
        term != "dumb" && TERMINALS.is_match(&term)
    }
}
