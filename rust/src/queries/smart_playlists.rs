//! `SmartPlaylistQueryModifier` and `SongRepository::limitToSmartPlaylistRules`: the songs a smart
//! playlist's rules match. A song matches when it matches every rule of any one group.
//!
//! The clauses are the SQL PHP sends, value bindings included, because the databases compare them
//! differently: PHP binds integers as integers and every other value as text, which SQLite
//! compares by the column's affinity (and an expression such as the play count's `COALESCE`, which
//! has none, never equals text). PostgreSQL gives PHP's text the column's type, failing on text
//! that isn't one, such as `1999.5` for a year; a typed text binding doesn't compare with a number
//! or a date, so on PostgreSQL the text is cast to the column's type instead.

use laravel::db::{self, Builder, Condition, Driver, Raw, Value, col};
use laravel::time::civil::{Date, DateTime};
use laravel::time::{Span, ToSpan};
use serde_json::Value as Json;

use crate::helpers::php;
use crate::models::{SmartPlaylistModel as Model, SmartPlaylistOperator as Operator, SmartPlaylistRule};
use crate::models::{SmartPlaylistRuleGroup, now};

/// `limitToSmartPlaylistRules`: groups are OR'ed and the rules of a group AND'ed. A group without
/// rules adds nothing, as Laravel drops an empty nested `where`, so rules in no group match all.
pub fn limit_to_rules<M>(query: Builder<M>, groups: &[SmartPlaylistRuleGroup]) -> laravel::Result<Builder<M>> {
    let driver = db::default_connection()?.driver();
    let groups: Vec<Condition> = groups
        .iter()
        .filter(|group| !group.rules.is_empty())
        .map(|group| db::all(group.rules.iter().map(|rule| apply_rule(rule, driver))))
        .collect();

    Ok(if groups.is_empty() {
        query
    } else {
        query.filter(db::any(groups))
    })
}

/// `SmartPlaylistQueryModifier::applyRule`.
fn apply_rule(rule: &SmartPlaylistRule, driver: Driver) -> Condition {
    let model = rule.model;
    let mut operator = rule.operator;
    let mut value = rule.value.clone();

    // Dates are stored as timestamps, so a day becomes a range to the start of the next day: "is
    // 2023-10-01" becomes "is between 2023-10-01 and 2023-10-02".
    if model.is_date() && matches!(operator, Operator::Is | Operator::IsNot) {
        operator = if operator == Operator::Is {
            Operator::IsBetween
        } else {
            Operator::IsNotBetween
        };
        value = vec![value[0].clone(), value[0].clone()];
    }
    if model.is_date() && operator.takes_two_values() {
        value[1] = next_day(&value[1]);
    }

    if model == Model::Genre {
        // `whereHas`/`whereDoesntHave` on the genres take care of the negation, so a negative
        // operator turns positive inside: "genre is not Rock" has no genre that is Rock.
        let inner = match operator {
            Operator::IsNot => Operator::Is,
            Operator::NotContain => Operator::Contains,
            Operator::IsNotBetween => Operator::IsBetween,
            other => other,
        };
        let has_genre = db::exists(
            db::table("genres")
                .join("genre_song", col("genres.id").eq(col("genre_song.genre_id")))
                .filter(col("songs.id").eq(col("genre_song.song_id")))
                .filter(clause(model, inner, &value, driver)),
        );

        return if rule.operator.is_negative() {
            !has_genre
        } else {
            has_genre
        };
    }

    let condition = clause(model, operator, &value, driver);
    let matches_unset = !model.requires_raw_query() && (operator.is_negative() || operator == Operator::NotInLast);

    if matches_unset {
        condition | col(model.columns()[PLAIN]).is_null()
    } else {
        condition
    }
}

/// `generateParameters`, as the one clause it makes.
fn clause(model: Model, operator: Operator, value: &[Json], driver: Driver) -> Condition {
    let columns = model.columns();
    let like = matches!(
        operator,
        Operator::BeginsWith | Operator::EndsWith | Operator::Contains | Operator::NotContain
    );
    let column = if model.is_text() {
        match driver {
            Driver::MySql | Driver::MariaDb => columns[PLAIN],
            // SQLite's `like` already ignores ASCII case; `=` needs the collation.
            Driver::Sqlite if matches!(operator, Operator::Is | Operator::IsNot) => columns[NOCASE],
            Driver::Sqlite => columns[PLAIN],
            Driver::Postgres => columns[LOWER],
        }
    } else if driver == Driver::Postgres && like && !model.requires_raw_query() {
        // Laravel's PostgreSQL grammar compares a `where(col, 'like', ..)` as text.
        columns[TEXT]
    } else {
        columns[PLAIN]
    };

    let text = |index: usize| {
        let text = php_string(&value[index]);
        if model.is_text() { text.to_lowercase() } else { text }
    };
    let scalar = |index: usize| {
        if model.is_text() {
            text_value(text(index))
        } else {
            bind(&value[index], driver)
        }
    };
    let cast = (driver == Driver::Postgres && !like)
        .then(|| model.postgres_cast())
        .flatten();

    let (operator_sql, values) = match operator {
        Operator::BeginsWith => (" LIKE ", vec![text_value(format!("{}%", text(0)))]),
        Operator::EndsWith => (" LIKE ", vec![text_value(format!("%{}", text(0)))]),
        Operator::Contains => (" LIKE ", vec![text_value(format!("%{}%", text(0)))]),
        Operator::NotContain => (" NOT LIKE ", vec![text_value(format!("%{}%", text(0)))]),
        Operator::Is => (" = ", vec![scalar(0)]),
        Operator::IsNot => (" <> ", vec![scalar(0)]),
        Operator::IsGreaterThan => (" > ", vec![scalar(0)]),
        Operator::IsLessThan => (" < ", vec![scalar(0)]),
        Operator::IsBetween => (" BETWEEN ", vec![scalar(0), scalar(1)]),
        Operator::IsNotBetween => (" NOT BETWEEN ", vec![scalar(0), scalar(1)]),
        Operator::InLast => (" >= ", vec![days_ago(&value[0])]),
        Operator::NotInLast => (" < ", vec![days_ago(&value[0])]),
    };

    sql(column, operator_sql, values, cast).into()
}

/// `{column}{operator}?`, or `? AND ?` for two values, with the values bound and cast with `cast`.
fn sql(column: &'static str, operator: &'static str, values: Vec<Value<'static>>, cast: Option<&'static str>) -> Raw {
    // `db::raw!` takes its SQL as a literal; its expansion builds the same parts from these
    // `'static` pieces, which come from the fixed column and operator lists above.
    let mut raw = Raw::__template();
    raw.__sql(column);
    raw.__sql(operator);
    for (index, value) in values.into_iter().enumerate() {
        if index > 0 {
            raw.__sql(" AND ");
        }
        if cast.is_some() {
            raw.__sql("CAST(");
        }
        raw.__value(value);
        if let Some(cast) = cast {
            raw.__sql(cast);
        }
    }
    raw
}

const PLAIN: usize = 0;
const NOCASE: usize = 1;
const LOWER: usize = 2;
const TEXT: usize = 3;

macro_rules! forms {
    ($column:literal) => {
        [
            $column,
            concat!($column, " COLLATE NOCASE"),
            concat!("LOWER(", $column, ")"),
            concat!($column, "::text"),
        ]
    };
}

impl Model {
    /// `toColumnName()`, and the forms of it a clause compares.
    const fn columns(self) -> [&'static str; 4] {
        match self {
            Self::AlbumName => forms!("songs.album_name"),
            Self::ArtistName => forms!("songs.artist_name"),
            Self::DateAdded => forms!("songs.created_at"),
            Self::DateModified => forms!("songs.updated_at"),
            Self::Genre => forms!("genres.name"),
            Self::LastPlayed => forms!("interactions.last_played_at"),
            Self::Length => forms!("songs.length"),
            Self::PlayCount => forms!("COALESCE(interactions.play_count, 0)"),
            Self::Title => forms!("songs.title"),
            Self::UserId => forms!("interactions.user_id"),
            Self::Year => forms!("songs.year"),
        }
    }

    /// The end of a cast to the column's PostgreSQL type, for every column but text.
    const fn postgres_cast(self) -> Option<&'static str> {
        match self {
            Self::AlbumName | Self::ArtistName | Self::Genre | Self::Title => None,
            Self::DateAdded | Self::DateModified | Self::LastPlayed => Some(" AS TIMESTAMP)"),
            Self::Length => Some(" AS DOUBLE PRECISION)"),
            Self::PlayCount | Self::Year => Some(" AS INTEGER)"),
            Self::UserId => Some(" AS BIGINT)"),
        }
    }

    /// The play count is computed, so PHP queries it with `whereRaw`.
    const fn requires_raw_query(self) -> bool {
        matches!(self, Self::PlayCount)
    }
}

/// A value bound as PHP binds it: an integer as an integer, anything else as its text. On
/// PostgreSQL, everything is text that the clause casts.
fn bind(value: &Json, driver: Driver) -> Value<'static> {
    match value.as_i64() {
        Some(integer) if driver != Driver::Postgres => Value::BigInteger(Some(integer)),
        _ => text_value(php_string(value)),
    }
}

fn text_value(text: String) -> Value<'static> {
    Value::Text(Some(text.into()))
}

/// PHP's `"{$value}"` of a rule value.
fn php_string(value: &Json) -> String {
    match value {
        Json::Number(number) if !number.is_f64() => number.to_string(),
        Json::Number(number) => php::float_to_string(number.as_f64().unwrap_or_default()),
        other => php::string(other).unwrap_or_default(),
    }
}

/// `Carbon::createFromFormat('Y-m-d', $date)->addDay()->format('Y-m-d')`.
fn next_day(date: &Json) -> Json {
    let text = php_string(date);
    Date::strptime("%Y-%m-%d", &text)
        .ok()
        .and_then(|date| date.checked_add(1.days()).ok())
        .map_or_else(
            || date.clone(),
            |date| Json::from(date.strftime("%Y-%m-%d").to_string()),
        )
}

/// `now()->subDays($days)`, bound as Laravel binds a date: `Y-m-d H:i:s`.
fn days_ago(days: &Json) -> Value<'static> {
    #[allow(clippy::cast_possible_truncation)]
    let days = php_string(days).trim().parse::<f64>().unwrap_or_default() as i64;
    // Spans hold up to about 20,000 years of days; the result saturates at the calendar's ends.
    let span = Span::new()
        .try_days(days.clamp(-7_304_484, 7_304_484))
        .unwrap_or_default();
    let moment = now()
        .checked_sub(span)
        .unwrap_or(if days > 0 { DateTime::MIN } else { DateTime::MAX });

    text_value(moment.strftime("%Y-%m-%d %H:%M:%S").to_string())
}
