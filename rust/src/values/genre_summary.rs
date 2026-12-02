/// A genre with how many songs it has and their total length (app/Values/GenreSummary.php).
#[derive(Clone, Debug, PartialEq)]
pub struct GenreSummary {
    pub public_id: String,
    pub name: String,
    pub song_count: i64,
    pub length: f64,
}
