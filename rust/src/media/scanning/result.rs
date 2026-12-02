//! Port of `App\Values\Scanning\ScanResult`.

use std::fmt;

use crate::enums::ScanResultType;

/// What scanning one file did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanResult {
    pub path: String,
    pub kind: ScanResultType,
    pub error: Option<String>,
}

impl ScanResult {
    pub fn success(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            kind: ScanResultType::Success,
            error: None,
        }
    }

    pub fn skipped(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            kind: ScanResultType::Skipped,
            error: None,
        }
    }

    pub fn error(path: impl Into<String>, error: Option<String>) -> Self {
        Self {
            path: path.into(),
            kind: ScanResultType::Error,
            error,
        }
    }

    pub fn is_success(&self) -> bool {
        self.kind == ScanResultType::Success
    }

    pub fn is_skipped(&self) -> bool {
        self.kind == ScanResultType::Skipped
    }

    pub fn is_error(&self) -> bool {
        self.kind == ScanResultType::Error
    }

    pub fn is_valid(&self) -> bool {
        self.is_success() || self.is_skipped()
    }
}

/// `Success: /path`, or `Error: /path - message`.
impl fmt::Display for ScanResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            ScanResultType::Success => "Success",
            ScanResultType::Error => "Error",
            ScanResultType::Skipped => "Skipped",
        };
        write!(f, "{kind}: {}", self.path)?;

        if self.is_error() {
            write!(f, " - {}", self.error.as_deref().unwrap_or_default())?;
        }

        Ok(())
    }
}
