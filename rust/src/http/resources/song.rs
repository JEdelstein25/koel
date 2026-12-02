//! `SongResource`, `SongFileResource` and `CollaborativeSongResource`, and their collections, which
//! are arrays of them.

use laravel::model::{ModelList, Relation};
use laravel::time::civil::DateTime;
use serde_json::{Value, json};

use super::{Fields, ResourceContext, Row, Viewing, image_url, or_else, serialize_date};
use crate::enums::{Edition, PlayableType, SongStorageType};
use crate::helpers::avatar_or_gravatar;
use crate::models::{Album, Song};
use crate::queries::InUserContext;

/// Loads what the song resource reads, as PHP's `Song` eager-loads it: the album with its artist,
/// the artist, the podcast, the genres and the owner, and in Plus the analysis.
pub async fn load_song_relations(
    rows: Vec<InUserContext<Song>>,
    edition: Edition,
) -> laravel::Result<Vec<InUserContext<Song>>> {
    let (mut songs, rows): (Vec<Song>, Vec<InUserContext<()>>) = rows.into_iter().map(|row| row.take_model()).unzip();
    songs
        .load((
            Song::album.with(Album::artist),
            Song::artist,
            Song::podcast,
            Song::genres,
            Song::owner,
        ))
        .await?;
    if edition.is_plus() {
        songs.load(Song::analysis).await?;
    }

    Ok(rows
        .into_iter()
        .zip(songs)
        .map(|(row, song)| row.with_model(song))
        .collect())
}

/// `SongResource`: a song or a podcast episode.
pub fn song(row: &impl Row<Song>, context: &ResourceContext) -> Value {
    let song = row.model();
    let embedding = context.embedding_mode();
    let viewer = !embedding;
    let album = song.album.as_ref();
    let album_artist = album.and_then(|album| album.artist.as_ref());

    let mut data = Fields::default();
    data.put(
        "type",
        match song.playable_type() {
            PlayableType::Song => "songs",
            PlayableType::PodcastEpisode => "episodes",
        },
    )
    .put("id", song.id.as_str())
    .put("title", song.title())
    .put("title_sort", song.title_sort.as_str())
    .put_when(viewer, "lyrics", || song.lyrics().into())
    .put_when(viewer, "album_id", || json!(song.album_id))
    .put("album_name", song.album_name.as_deref())
    .put_when(viewer, "artist_id", || json!(song.artist_id))
    .put("artist_name", song.artist.as_ref().map(|artist| artist.name()))
    .put_when(viewer, "album_artist_id", || {
        json!(album_artist.map(|artist| &artist.id))
    })
    .put_when(viewer, "album_artist_name", || {
        json!(album_artist.map(|artist| artist.name()))
    })
    .put("album_cover", image_url(album.and_then(|album| album.cover.as_deref())))
    .put(
        "album_small_cover",
        image_url(album.and_then(|album| or_else(album.small_cover.as_deref(), album.cover.as_deref()))),
    )
    .put("length", song.length)
    .put_when(viewer, "liked", || json!(row.favorite()))
    .put_when(viewer, "favorite", || json!(row.favorite()))
    .put_when(viewer, "rating", || json!(row.rating()))
    .put_when(viewer, "play_count", || json!(row.play_count()))
    .put("track", song.track)
    .put("track_label", song.track_label.as_deref())
    .put_when(viewer, "disc", || json!(song.disc))
    .put_when(viewer, "genre", || json!(song.genre()))
    .put_when(viewer, "year", || json!(song.year))
    .put_when(viewer, "is_public", || json!(song.is_public))
    .put_when(viewer, "created_at", || serialize_date(song.created))
    .put_when(context.musicbrainz_enabled && viewer, "mbid", || json!(song.mbid));

    if context.edition.is_plus() {
        let analysis = song.analysis.as_ref();
        data.put("loudness", analysis.map(|analysis| analysis.loudness))
            .put("true_peak", analysis.map(|analysis| analysis.true_peak))
            .put_when(viewer, "hidden", || json!(row.hidden()));
    }

    if let Viewing::Embed(playback) = &context.viewing {
        data.put("embed_stream_url", (playback.0)(song));
    }

    if song.is_episode() {
        let podcast = song.podcast.as_ref();
        let metadata = &song.episode_metadata;
        data.put_when(viewer, "episode_description", || json!(metadata.description))
            .put("episode_link", metadata.link.as_deref())
            .put(
                "episode_image",
                metadata
                    .image
                    .as_deref()
                    .or(podcast.map(|podcast| podcast.image.as_str())),
            )
            .put_when(viewer, "podcast_id", || json!(podcast.map(|podcast| &podcast.id)))
            .put("podcast_title", podcast.map(|podcast| podcast.title.as_str()))
            .put(
                "podcast_author",
                podcast.and_then(|podcast| podcast.metadata.author.as_deref()),
            );
    } else {
        data.put_when(viewer, "owner_id", || {
            json!(song.owner.as_ref().and_then(|owner| owner.public_id.as_deref()))
        })
        .put_when(viewer, "file_size", || json!(song.file_size))
        .put_when(viewer, "is_external", || {
            json!(context.edition.is_plus() && context.user_id().is_none_or(|id| !song.owned_by(id)))
        });
    }

    data.into_value()
}

/// `SongFileResource`: a locally stored song with its file name.
///
/// # Panics
///
/// Panics for a song stored elsewhere, as PHP's assertion fails.
pub fn song_file(row: &impl Row<Song>, context: &ResourceContext) -> Value {
    assert_eq!(
        row.model().storage,
        SongStorageType::Local,
        "a song file resource is for a local song"
    );

    let mut data = song(row, context);
    data["basename"] = row.model().basename().into();
    data
}

/// Who added a song to a collaborative playlist, and when: the `collaborator_*` and `added_at`
/// columns of PHP's playlist song query in Plus.
#[derive(Clone, Debug)]
pub struct Collaboration {
    pub public_id: Option<String>,
    pub name: String,
    pub email: String,
    pub avatar: Option<String>,
    /// `playlist_song.created_at`, which PHP doesn't cast.
    pub added_at: Option<DateTime>,
}

/// `CollaborativeSongResource`: a song of a collaborative playlist, with who added it and when.
pub fn collaborative_song(row: &impl Row<Song>, collaboration: &Collaboration, context: &ResourceContext) -> Value {
    let mut data = song(row, context);
    data["collaboration"] = json!({
        "user": {
            "type": "playlist-collaborators",
            "id": collaboration.public_id,
            "name": collaboration.name,
            "avatar": avatar_or_gravatar(collaboration.avatar.as_deref(), &collaboration.email),
        },
        "added_at": collaboration
            .added_at
            .map(|time| time.strftime("%Y-%m-%d %H:%M:%S").to_string()),
        "fmt_added_at": collaboration.added_at.map(diff_for_humans),
    });
    data
}

/// Carbon's `diffForHumans()` of a time from now, in English: the largest whole unit, such as
/// "3 weeks ago" or "1 month from now", with months and years by the calendar as PHP's
/// `DateTime::diff` counts them.
fn diff_for_humans(time: DateTime) -> String {
    let now = laravel::now().datetime();
    // A future time is that much nearer than a fractional current second suggests.
    let now_second = now
        .with()
        .subsec_nanosecond(0)
        .build()
        .expect("whole seconds are a valid time");
    let now = if time > now_second && now.subsec_nanosecond() > 0 {
        now_second + laravel::time::SignedDuration::from_secs(1)
    } else {
        now_second
    };

    let past = time <= now;
    let (earlier, later) = if past { (time, now) } else { (now, time) };
    let (years, months, days, hours, minutes, seconds) = calendar_diff(earlier, later, !past);
    let (weeks, days) = (days / 7, days % 7);

    let (value, unit) = [
        (years, "year"),
        (months, "month"),
        (weeks, "week"),
        (days, "day"),
        (hours, "hour"),
        (minutes, "minute"),
        (seconds, "second"),
    ]
    .into_iter()
    .find(|(value, _)| *value != 0)
    .unwrap_or((0, "second"));
    let plural = if value == 1 { "" } else { "s" };

    format!("{value} {unit}{plural} {}", if past { "ago" } else { "from now" })
}

/// timelib's `timelib_diff` of two UTC times: each field of `later` minus `earlier`, with
/// borrowed days counted from the months near the base time, `earlier` when `inverted` (the
/// time is in the future) and `later` otherwise.
fn calendar_diff(earlier: DateTime, later: DateTime, inverted: bool) -> (i64, i64, i64, i64, i64, i64) {
    fn carry(value: &mut i64, next: &mut i64, size: i64) {
        *next += value.div_euclid(size);
        *value = value.rem_euclid(size);
    }

    let field = |time: DateTime| {
        [
            i64::from(time.year()),
            i64::from(time.month()),
            i64::from(time.day()),
            i64::from(time.hour()),
            i64::from(time.minute()),
            i64::from(time.second()),
        ]
    };
    let ([y1, m1, d1, h1, i1, s1], [y2, m2, d2, h2, i2, s2]) = (field(earlier), field(later));
    let (mut y, mut m, mut d, mut h, mut i, mut s) = (y2 - y1, m2 - m1, d2 - d1, h2 - h1, i2 - i1, s2 - s1);

    carry(&mut s, &mut i, 60);
    carry(&mut i, &mut h, 60);
    carry(&mut h, &mut d, 24);
    carry(&mut m, &mut y, 12);

    let base = if inverted { earlier } else { later };
    let mut month = base.date().first_of_month();
    if !inverted {
        month = month
            .checked_sub(laravel::time::Span::new().months(1))
            .expect("a month before a date");
    }
    while d < 0 {
        d += i64::from(month.days_in_month());
        m -= 1;
        let step = laravel::time::Span::new().months(if inverted { -1 } else { 1 });
        month = month.checked_add(step).expect("a neighbouring month");
    }
    carry(&mut m, &mut y, 12);

    (y, m, d, h, i, s)
}
