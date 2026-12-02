//! `App\Services\DotenvEditor`: writes keys into the app's `.env` the way Laravel's
//! `Env::writeVariables` does, and puts the file back as it was after a failed change.

use std::path::PathBuf;

pub struct DotenvEditor {
    path: PathBuf,
    backup: Option<String>,
}

impl Default for DotenvEditor {
    /// The app's `.env`: PHP's `environmentFilePath()`, in the base path.
    fn default() -> Self {
        Self::new(laravel::config().app.base_path.join(".env"))
    }
}

impl DotenvEditor {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            backup: None,
        }
    }

    /// `setKey`: writes one key, replacing its current value.
    ///
    /// # Errors
    ///
    /// Fails when the file doesn't exist or can't be written.
    pub fn set_key(&mut self, key: &str, value: &str) -> laravel::Result<&mut Self> {
        self.set_keys(&[(key, value)])
    }

    /// `setKeys`: writes each key in order, replacing current values.
    ///
    /// # Errors
    ///
    /// Fails when the file doesn't exist or can't be written.
    pub fn set_keys<K: AsRef<str>, V: AsRef<str>>(&mut self, variables: &[(K, V)]) -> laravel::Result<&mut Self> {
        if !self.path.exists() {
            return Err(laravel::Error::msg(format!(
                "The file [{}] does not exist.",
                self.path.display()
            )));
        }

        let contents = std::fs::read_to_string(&self.path)?;
        let mut lines: Vec<String> = contents.split('\n').map(str::to_owned).collect();
        for (key, value) in variables {
            lines = add_variable_to_env_contents(key.as_ref(), value.as_ref(), lines);
        }
        std::fs::write(&self.path, lines.join("\n"))?;

        Ok(self)
    }

    /// `backup`: remembers the file's contents for [`restore`](Self::restore).
    ///
    /// # Errors
    ///
    /// Fails when the file can't be read.
    pub fn backup(&mut self) -> laravel::Result<&mut Self> {
        self.backup = Some(std::fs::read_to_string(&self.path)?);

        Ok(self)
    }

    /// `restore`: writes back what [`backup`](Self::backup) read.
    ///
    /// # Errors
    ///
    /// Fails without a backup, or when the file can't be written.
    pub fn restore(&mut self) -> laravel::Result<()> {
        let backup = self
            .backup
            .take()
            .ok_or_else(|| laravel::Error::msg("No backup captured. Call backup() before restore()."))?;
        std::fs::write(&self.path, backup)?;

        Ok(())
    }
}

/// `Env::addVariableToEnvContents` with `$overwrite`: an existing line for the key is replaced;
/// otherwise the line goes after the last line sharing the key's prefix (`AWS_` for `AWS_REGION`),
/// or at the end after a blank line.
fn add_variable_to_env_contents(key: &str, value: &str, mut lines: Vec<String>) -> Vec<String> {
    let prefix = format!("{}_", key.split('_').next().unwrap_or_default());
    let should_quote = value.is_empty() || !value.chars().all(|character| character.is_ascii_alphanumeric());
    let variations = [
        format!("{key}={}", prepare_quoted_value(value)),
        format!("{key}={value}"),
    ];
    let line_to_add = if value.is_empty() {
        format!("{key}=")
    } else if should_quote {
        variations[0].clone()
    } else {
        variations[1].clone()
    };

    let mut last_prefix_index = None;
    let empty_line = format!("{key}=");
    for (index, line) in lines.iter_mut().enumerate() {
        if line.starts_with(&prefix) {
            last_prefix_index = Some(index);
        }

        // The exact line is already there.
        if variations.contains(line) {
            return lines;
        }

        if line.starts_with(&empty_line) {
            *line = line_to_add;

            return lines;
        }
    }

    match last_prefix_index {
        Some(index) => lines.insert(index + 1, line_to_add),
        None => {
            if lines.last().is_some_and(|line| !line.is_empty()) {
                lines.push(String::new());
            }
            lines.push(line_to_add);
        }
    }

    lines
}

/// `Env::prepareQuotedValue`: single quotes when the value has a double quote, otherwise double
/// quotes, with PHP's `addslashes` except for the other kind of quote.
fn prepare_quoted_value(value: &str) -> String {
    let (quote, except) = if value.contains('"') { ('\'', '"') } else { ('"', '\'') };
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push(quote);
    for character in value.chars() {
        match character {
            '\0' => quoted.push_str("\\0"),
            '\\' | '\'' | '"' if character != except => {
                quoted.push('\\');
                quoted.push(character);
            }
            _ => quoted.push(character),
        }
    }
    quoted.push(quote);

    quoted
}
