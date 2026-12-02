//! How koel's commands print messages: to stdout, as PHP's artisan does (#239).
//!
//! Laravel Rust's `Console::info`, `success`, `step`, `warn`, `error` and `note` write to stderr,
//! but artisan's `$this->info()`, `$this->components->info()` and their siblings write to stdout,
//! where cron jobs and scripts capture them. Commands print through [`ArtisanOutput`] instead,
//! and `rust/clippy.toml` refuses the framework's methods everywhere else. Progress bars and
//! prompts stay the framework's, on stderr.
//!
//! Like Laravel's `OutputStyle`, the helper counts the newlines the last line ended with, so a
//! component block (`components_*`) starts after exactly one blank line however it was reached.
//! The count lives in the command's context, so write every stdout line through this trait:
//! `Console::line`, `markup` and `new_line` are refused too, because they would bypass it.

#![allow(clippy::disallowed_methods)]

use std::sync::LazyLock;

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

/// Artisan's ways of printing a message, each one line or block on stdout. Plain text is escaped;
/// only `markup_line` and `components_bullet_list` take markup. `-q` silences all of them, as it
/// silences artisan's.
pub trait ArtisanOutput {
    /// `$this->output->writeln($markup)`: one line of Laravel Rust markup, such as `<fg=red>x</>`.
    fn markup_line(&mut self, markup: impl AsRef<str>);

    /// `$this->line($text)`.
    fn plain_line(&mut self, text: impl AsRef<str>);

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
        self.markup(markup);
        set_new_lines_written(trailing_newlines(markup) + 1);
    }

    fn plain_line(&mut self, text: impl AsRef<str>) {
        self.markup_line(escape_markup(text));
    }

    fn blank_line(&mut self) {
        self.new_line();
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

/// `EnsureRelativePaths`: paths under PHP's `base_path()`, the repository root (the Rust app's
/// base path is `rust/`; see `helpers::public_path`), are shown relative to it.
fn relative_paths(text: &str) -> String {
    let Ok(base) = std::fs::canonicalize(laravel::config().app.base_path.join("..")) else {
        return text.to_owned();
    };

    text.replace(&format!("{}/", base.to_string_lossy()), "")
}
