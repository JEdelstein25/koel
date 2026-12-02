/// One figure of the library statistics (app/Values/Statistics/LibraryStatistic.php).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryStatistic {
    pub key: String,
    pub label: String,
    pub value: i64,
    pub unit: LibraryStatisticUnit,
    pub used: Option<i64>,
    pub limit: Option<i64>,
}

/// app/Enums/LibraryStatisticUnit.php.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibraryStatisticUnit {
    #[default]
    Count,
    Bytes,
}

impl LibraryStatisticUnit {
    pub fn value(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::Bytes => "bytes",
        }
    }
}
