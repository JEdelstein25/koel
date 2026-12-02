//! The pagination strategies of app/Repositories/Pagination: offset pages (`OffsetStrategy`,
//! Laravel's `simplePaginate`) and cursor pages (`CursorStrategy`, `CursorCondition` and
//! `StoredValueCursorPaginator`), chosen per request as `PaginationStrategyResolver` does.
//!
//! A cursor is Laravel's `Cursor::encode()`: URL-safe base64 without padding of PHP's
//! `json_encode` of the sort values of a row, keyed by the sort column names, plus
//! `_pointsToNextItems`. The values are what the database returned, as PHP's PDO reads them, so
//! the cursors match PHP's byte for byte and either backend reads the other's.
//!
//! The builder doesn't expose its orderings, so a paginated query passes its sort as
//! [`SortKey`]s and the strategy orders by them, where PHP reads the builder's `orders`.

use std::collections::{HashMap, HashSet};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use laravel::db::sqlx::{AssertSqlSafe, Column, Row, TypeInfo, ValueRef};
use laravel::db::{self, AnyRow, Builder, Condition, Driver, Expr, FromRow, Value};
use laravel::time::civil::DateTime;
use serde_json::Value as Json;

use crate::helpers::{json_encode, php};

/// How a list is paginated: by page number, or by a cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// `OffsetStrategy`: the page from the `page` query parameter, 1 when it's missing or invalid.
    Offset { page: u64 },
    /// `CursorStrategy`: the encoded cursor; none, an empty one or one that doesn't decode is the
    /// first page.
    Cursor(Option<String>),
}

impl Strategy {
    /// `PaginationStrategyResolver::resolve`: a `cursor` query parameter, even an empty one, asks
    /// for cursor pages. `page` is read as Laravel's `Paginator::resolveCurrentPage` does.
    pub fn resolve(cursor: Option<&str>, page: Option<&str>) -> Self {
        match cursor {
            Some(cursor) => Self::Cursor(Some(cursor.to_owned()).filter(|cursor| !cursor.is_empty())),
            None => Self::Offset {
                page: page
                    .and_then(|page| page.trim().parse::<u64>().ok())
                    .filter(|page| *page >= 1)
                    .unwrap_or(1),
            },
        }
    }
}

/// One column a paginated query sorts by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortKey {
    /// The name the cursor stores its value under, as PHP's `orderBy` names it, such as
    /// `songs.title_sort` or the alias `user_rating_score`.
    pub name: String,
    /// The SQL it sorts by.
    pub expression: String,
    pub descending: bool,
    /// Whether to select `expression` as `name`, for a key that sorts by an alias PHP selects
    /// along with its ordering (`user_rating_score`, `genre_sort_name`).
    pub select: bool,
}

impl SortKey {
    /// A sort by a column, such as `songs.year`.
    pub fn column(name: &str, descending: bool) -> Self {
        Self {
            name: name.to_owned(),
            expression: name.to_owned(),
            descending,
            select: false,
        }
    }

    /// A sort by an expression the query selects as `name`. With `select`, the strategy selects
    /// it; otherwise the query already does, as `with_user_context` selects `favorite`.
    pub fn alias(name: &str, expression: &str, descending: bool, select: bool) -> Self {
        Self {
            name: name.to_owned(),
            expression: format!("({expression})"),
            descending,
            select,
        }
    }

    fn order(&self) -> db::Order {
        let expression = db::raw!(AssertSqlSafe(self.expression.clone()));
        if self.descending {
            expression.desc()
        } else {
            expression.asc()
        }
    }
}

/// `Illuminate\Pagination\Cursor`: the sort values of a row, and which way the next page goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Cursor {
    /// The values by sort name, in the order of the sort.
    pub parameters: Vec<(String, Json)>,
    pub points_to_next_items: bool,
}

impl Cursor {
    /// `Cursor::encode()`.
    pub fn encode(&self) -> String {
        let mut json = String::from("{");
        for (name, value) in &self.parameters {
            json.push_str(&json_encode(&Json::from(name.as_str())));
            json.push(':');
            json.push_str(&json_encode(value));
            json.push(',');
        }
        json.push_str("\"_pointsToNextItems\":");
        json.push_str(if self.points_to_next_items { "true" } else { "false" });
        json.push('}');

        URL_SAFE_NO_PAD.encode(json)
    }

    /// `Cursor::fromEncoded()`: none when it isn't base64 of a JSON object with
    /// `_pointsToNextItems`. Like PHP's `base64_decode`, characters outside the alphabet are
    /// skipped.
    pub fn decode(encoded: &str) -> Option<Self> {
        let alphabet: String = encoded
            .chars()
            .map(|character| match character {
                '+' => '-',
                '/' => '_',
                character => character,
            })
            .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
            .collect();
        // PHP drops a dangling sixth bit group, which a strict decoder refuses.
        let usable = if alphabet.len() % 4 == 1 {
            &alphabet[..alphabet.len() - 1]
        } else {
            &alphabet
        };
        let bytes = URL_SAFE_NO_PAD.decode(usable).ok()?;
        let Json::Object(mut parameters) = serde_json::from_slice::<Json>(&bytes).ok()? else {
            return None;
        };
        let points_to_next_items = php::truthy_value(&parameters.remove("_pointsToNextItems")?);

        Some(Self {
            parameters: parameters.into_iter().collect(),
            points_to_next_items,
        })
    }

    /// `Cursor::parameter()`: PHP throws when the cursor lacks it.
    fn parameter(&self, name: &str) -> laravel::Result<&Json> {
        self.parameters
            .iter()
            .find(|(parameter, _)| parameter == name)
            .map(|(_, value)| value)
            .ok_or_else(|| laravel::Error::msg(format!("Unable to find parameter [{name}] in pagination item.")))
    }

    fn points_to_previous_items(&self) -> bool {
        !self.points_to_next_items
    }
}

/// A page of a paginated list.
#[derive(Clone, Debug)]
pub enum Page<T> {
    Offset(OffsetPage<T>),
    Cursor(CursorPage<T>),
}

impl<T> Page<T> {
    pub fn items(&self) -> &[T] {
        match self {
            Self::Offset(page) => &page.items,
            Self::Cursor(page) => &page.items,
        }
    }

    pub fn into_items(self) -> Vec<T> {
        match self {
            Self::Offset(page) => page.items,
            Self::Cursor(page) => page.items,
        }
    }

    pub fn map<U>(self, f: impl FnMut(T) -> U) -> Page<U> {
        match self {
            Self::Offset(page) => Page::Offset(page.map(f)),
            Self::Cursor(page) => Page::Cursor(page.map(f)),
        }
    }

    /// The page with `cast` applied to each value of its next and previous cursors, given the
    /// value's sort name.
    pub fn cast_cursors(self, cast: impl Fn(&str, Json) -> Json) -> Self {
        match self {
            Self::Offset(page) => Self::Offset(page),
            Self::Cursor(mut page) => {
                for cursor in [&mut page.next, &mut page.previous].into_iter().flatten() {
                    for (name, value) in &mut cursor.parameters {
                        *value = cast(name, std::mem::take(value));
                    }
                }
                Self::Cursor(page)
            }
        }
    }

    /// The page with its items run through `f` together, such as to load their relations.
    pub async fn try_map_items<U, F>(self, f: impl FnOnce(Vec<T>) -> F) -> laravel::Result<Page<U>>
    where
        F: Future<Output = laravel::Result<Vec<U>>>,
    {
        Ok(match self {
            Self::Offset(page) => {
                let OffsetPage {
                    items,
                    per_page,
                    current_page,
                    has_more,
                } = page;
                Page::Offset(OffsetPage {
                    items: f(items).await?,
                    per_page,
                    current_page,
                    has_more,
                })
            }
            Self::Cursor(page) => {
                let CursorPage {
                    items,
                    per_page,
                    cursor,
                    next,
                    previous,
                } = page;
                Page::Cursor(CursorPage {
                    items: f(items).await?,
                    per_page,
                    cursor,
                    next,
                    previous,
                })
            }
        })
    }
}

/// Laravel's `Paginator` (`simplePaginate`): a page by number, without a total.
#[derive(Clone, Debug)]
pub struct OffsetPage<T> {
    pub items: Vec<T>,
    pub per_page: u64,
    pub current_page: u64,
    /// Whether another page follows.
    pub has_more: bool,
}

impl<T> OffsetPage<T> {
    /// `firstItem()`: the position of the first item, none on an empty page.
    pub fn from(&self) -> Option<u64> {
        (!self.items.is_empty()).then(|| (self.current_page - 1) * self.per_page + 1)
    }

    /// `lastItem()`.
    pub fn to(&self) -> Option<u64> {
        self.from().map(|from| from + self.items.len() as u64 - 1)
    }

    pub fn map<U>(self, f: impl FnMut(T) -> U) -> OffsetPage<U> {
        OffsetPage {
            items: self.items.into_iter().map(f).collect(),
            per_page: self.per_page,
            current_page: self.current_page,
            has_more: self.has_more,
        }
    }
}

/// Laravel's `CursorPaginator`, with the cursors `StoredValueCursorPaginator` builds from the
/// stored values of the first and last rows.
#[derive(Clone, Debug)]
pub struct CursorPage<T> {
    pub items: Vec<T>,
    pub per_page: u64,
    /// The cursor this page was fetched with.
    pub cursor: Option<Cursor>,
    /// `nextCursor()`.
    pub next: Option<Cursor>,
    /// `previousCursor()`.
    pub previous: Option<Cursor>,
}

impl<T> CursorPage<T> {
    /// `next_cursor` of the JSON: none on the last page.
    pub fn next_cursor(&self) -> Option<String> {
        self.next.as_ref().map(Cursor::encode)
    }

    /// `prev_cursor` of the JSON: none on the first page.
    pub fn prev_cursor(&self) -> Option<String> {
        self.previous.as_ref().map(Cursor::encode)
    }

    pub fn map<U>(self, f: impl FnMut(T) -> U) -> CursorPage<U> {
        CursorPage {
            items: self.items.into_iter().map(f).collect(),
            per_page: self.per_page,
            cursor: self.cursor,
            next: self.next,
            previous: self.previous,
        }
    }
}

/// `PaginationStrategy::apply`: one page of `query`, sorted by `keys` and then by `id_column`
/// (`table`'s key), read into `T`.
pub async fn apply<T: FromRow>(
    strategy: &Strategy,
    query: Builder,
    keys: Vec<SortKey>,
    table: &str,
    id_column: &str,
    per_page: u64,
) -> laravel::Result<Page<T>> {
    match strategy {
        Strategy::Offset { page } => offset(query, keys, id_column, per_page, *page).await.map(Page::Offset),
        Strategy::Cursor(cursor) => {
            let mut keys = keys;
            // The id follows in the leading key's direction, so the order stays one direction
            // where it can.
            let descending = keys.first().is_some_and(|key| key.descending);
            keys.push(SortKey::column(id_column, descending));

            cursor_paginate(query, keys, table, cursor.as_deref(), per_page)
                .await
                .map(Page::Cursor)
        }
    }
}

/// `OffsetStrategy` (`orderBy($idColumn)->simplePaginate()`).
async fn offset<T: FromRow>(
    query: Builder,
    keys: Vec<SortKey>,
    id_column: &str,
    per_page: u64,
    page: u64,
) -> laravel::Result<OffsetPage<T>> {
    let mut keys = keys;
    keys.push(SortKey::column(id_column, false));

    let mut items: Vec<T> = ordered(selecting(query, &keys), &keys)
        .offset((page - 1) * per_page)
        .limit(per_page + 1)
        .get()
        .await?;
    let has_more = items.len() as u64 > per_page;
    items.truncate(usize::try_from(per_page)?);

    Ok(OffsetPage {
        items,
        per_page,
        current_page: page,
        has_more,
    })
}

/// A cursor page of `query` ordered by exactly `keys`: `CursorStrategy` once it has added the
/// id, and Laravel's own `cursorPaginate` for a query that already ends in a unique column (the
/// media browser's `songs.path, songs.id`).
pub async fn cursor_paginate<T: FromRow>(
    query: Builder,
    keys: Vec<SortKey>,
    table: &str,
    cursor: Option<&str>,
    per_page: u64,
) -> laravel::Result<CursorPage<T>> {
    let cursor = cursor.filter(|cursor| !cursor.is_empty()).and_then(Cursor::decode);
    let mut keys = keys;
    if cursor.as_ref().is_some_and(Cursor::points_to_previous_items) {
        for key in &mut keys {
            key.descending = !key.descending;
        }
    }

    let mut query = selecting(query, &keys);
    if let Some(cursor) = &cursor {
        query = query.filter(past_cursor(&sort_values(&keys, table, cursor).await?)?);
    }

    let mut rows: Vec<WithValues<T>> = ordered(query, &keys).limit(per_page + 1).get().await?;
    let has_more = rows.len() as u64 > per_page;
    rows.truncate(usize::try_from(per_page)?);
    if cursor.as_ref().is_some_and(Cursor::points_to_previous_items) {
        rows.reverse();
    }

    let names = unique_names(&keys);
    let cursor_for = |row: Option<&WithValues<T>>, points_to_next_items| {
        row.map(|row| Cursor {
            parameters: names.iter().map(|name| (name.clone(), row.parameter(name))).collect(),
            points_to_next_items,
        })
    };

    let next = match &cursor {
        None if !has_more => None,
        Some(cursor) if cursor.points_to_next_items && !has_more => None,
        _ => cursor_for(rows.last(), true),
    };
    let previous = match &cursor {
        None => None,
        Some(cursor) if cursor.points_to_previous_items() && !has_more => None,
        _ => cursor_for(rows.first(), false),
    };

    Ok(CursorPage {
        items: rows.into_iter().map(|row| row.item).collect(),
        per_page,
        cursor,
        next,
        previous,
    })
}

fn selecting(query: Builder, keys: &[SortKey]) -> Builder {
    keys.iter().filter(|key| key.select).fold(query, |query, key| {
        query.add_select([db::raw!(AssertSqlSafe(key.expression.clone())).alias(key.name.clone())])
    })
}

fn ordered(query: Builder, keys: &[SortKey]) -> Builder {
    keys.iter().fold(query, |query, key| query.order_by(key.order()))
}

/// The sort names in their first order, as the paginator's parameters collapse repeats.
fn unique_names(keys: &[SortKey]) -> Vec<String> {
    let mut seen = HashSet::new();
    keys.iter()
        .filter(|key| seen.insert(key.name.clone()))
        .map(|key| key.name.clone())
        .collect()
}

/// `CursorSortKey`: a key with the cursor's value for it.
struct KeyValue<'a> {
    key: &'a SortKey,
    value: Value<'static>,
    nulls_come_after: bool,
}

impl KeyValue<'_> {
    fn expression(&self) -> Expr {
        Expr::from(db::raw!(AssertSqlSafe(self.key.expression.clone())))
    }

    fn is_null(&self) -> bool {
        matches!(self.value, Value::Text(None))
    }
}

/// `CursorStrategy::makeSortKeys`. NULLs sort first on MySQL and SQLite and last on PostgreSQL,
/// so a key sorted towards them may still have NULLs after a non-NULL cursor value, unless it's a
/// NOT NULL column of `table` (a joined table's column may still come back NULL).
async fn sort_values<'a>(keys: &'a [SortKey], table: &str, cursor: &Cursor) -> laravel::Result<Vec<KeyValue<'a>>> {
    let connection = db::default_connection()?;
    let postgres = connection.driver() == Driver::Postgres;
    let sorts_nulls_last = |key: &SortKey| key.descending != postgres;

    let needs_columns = postgres || keys.iter().any(sorts_nulls_last);
    let columns = if needs_columns {
        connection.schema().columns(table).await?
    } else {
        Vec::new()
    };
    let column = |name: &str| columns.iter().find(|column| format!("{table}.{}", column.name) == name);

    keys.iter()
        .map(|key| {
            let value = cursor.parameter(&key.name)?;
            let type_name = column(&key.name)
                .map(|column| column.type_name.to_lowercase())
                .unwrap_or_default();
            let kind = if !postgres {
                Bound::AsIs
            } else if type_name.starts_with("timestamp") || type_name.starts_with("date") {
                Bound::Time
            } else if ["int", "bigint", "smallint"]
                .iter()
                .any(|prefix| type_name.starts_with(prefix))
            {
                Bound::AsIs
            } else {
                Bound::Float
            };

            Ok(KeyValue {
                key,
                value: bound(value, kind),
                nulls_come_after: sorts_nulls_last(key) && column(&key.name).is_none_or(|column| column.nullable),
            })
        })
        .collect()
}

/// How a cursor value binds on PostgreSQL, from the type of the column it's for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Bound {
    AsIs,
    Time,
    /// Any number as a double: every key but the table's integer columns, such as
    /// `songs.length` or an album's summed length.
    Float,
}

/// A cursor value as a bound parameter. PostgreSQL won't compare a timestamp column with text,
/// which PHP's untyped parameters avoid, so a time column's value binds as a time. A number for
/// a key that isn't an integer column binds as a double, even a whole one (`json_encode` writes
/// 110.0 as 110): the statement cache reuses the statement a fractional value prepared, whose
/// float8 parameter would read an integer's bytes as a tiny double.
fn bound(value: &Json, kind: Bound) -> Value<'static> {
    match value {
        Json::Null => Value::Text(None),
        Json::Bool(value) => Value::Boolean(Some(*value)),
        Json::Number(number) => match number.as_i64() {
            Some(integer) if kind != Bound::Float => Value::BigInteger(Some(integer)),
            _ => Value::Double(number.as_f64()),
        },
        Json::String(text) if kind == Bound::Time => match text.parse::<DateTime>() {
            Ok(time) => Value::DateTime(Some(time)),
            Err(_) => Value::Text(Some(text.clone().into())),
        },
        Json::String(text) => Value::Text(Some(text.clone().into())),
        other => Value::Text(Some(other.to_string().into())),
    }
}

/// `CursorCondition::wherePastCursor`: a row-value comparison such as `(title, id) > (?, ?)`
/// when every key goes one way and has a value with no NULLs after it, otherwise a branch per
/// key; plus a bound on the leading key so the database can seek on its index.
fn past_cursor(keys: &[KeyValue<'_>]) -> laravel::Result<Condition> {
    let first = keys
        .first()
        .ok_or_else(|| laravel::Error::msg("a cursor page needs a sort"))?;
    let one_direction = keys.iter().all(|key| key.key.descending == first.key.descending);
    let comparable = one_direction && keys.iter().all(|key| !key.is_null() && !key.nulls_come_after);

    let mut conditions = Vec::new();
    if !first.is_null() && !first.nulls_come_after {
        conditions.push(if first.key.descending {
            first.expression().le(first.value.clone())
        } else {
            first.expression().ge(first.value.clone())
        });
    }

    if comparable {
        let columns = keys
            .iter()
            .map(|key| key.key.expression.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let values: Vec<Value<'static>> = keys.iter().map(|key| key.value.clone()).collect();
        let row = Expr::from(db::raw!(AssertSqlSafe(format!("({columns})"))));
        let placeholders = db::raw!("({...values})");

        conditions.push(if first.key.descending {
            row.lt(placeholders)
        } else {
            row.gt(placeholders)
        });

        return Ok(db::all(conditions));
    }

    let branches = keys.iter().enumerate().filter_map(|(index, key)| {
        if key.is_null() && key.nulls_come_after {
            return None;
        }

        let equal = keys[..index].iter().map(|equal| {
            if equal.is_null() {
                equal.expression().is_null()
            } else {
                equal.expression().eq(equal.value.clone())
            }
        });

        Some(db::all(equal.chain([past_key(key)])))
    });

    conditions.push(db::any(branches));

    Ok(db::all(conditions))
}

/// `CursorCondition::whereKeyPastCursor`.
fn past_key(key: &KeyValue<'_>) -> Condition {
    if key.is_null() {
        return key.expression().is_not_null();
    }

    let past = if key.key.descending {
        key.expression().lt(key.value.clone())
    } else {
        key.expression().gt(key.value.clone())
    };

    if key.nulls_come_after {
        past | key.expression().is_null()
    } else {
        past
    }
}

/// A row read into `T`, with every column's value as PHP's PDO reads it.
struct WithValues<T> {
    item: T,
    values: HashMap<String, Json>,
}

impl<T> WithValues<T> {
    /// `StoredValueCursorPaginator::getParametersForItem`: the stored value of the column named
    /// after the sort, or of the column named after its last segment (`songs.title_sort` is the
    /// row's `title_sort`). As in PHP, a sort by a joined column it doesn't select, such as
    /// `podcasts.title`, stores the row's own column of that name.
    fn parameter(&self, name: &str) -> Json {
        let short = name.rsplit('.').next().unwrap_or(name);

        self.values
            .get(name)
            .filter(|value| !value.is_null())
            .or_else(|| self.values.get(short))
            .cloned()
            .unwrap_or(Json::Null)
    }
}

impl<T: FromRow> FromRow for WithValues<T> {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        let mut values = HashMap::new();
        for index in 0..row.len() {
            let (name, value) = stored_value(row, index)?;
            values.entry(name).or_insert(value);
        }

        Ok(Self {
            item: T::from_row(row)?,
            values,
        })
    }
}

/// A column's name and value as PHP's PDO returns it (`ATTR_STRINGIFY_FETCHES` off): integers
/// and floats as numbers, PostgreSQL booleans as booleans, MySQL booleans as integers, and
/// decimals, times, MySQL's YEAR and text as strings.
fn stored_value(row: &AnyRow, index: usize) -> laravel::Result<(String, Json)> {
    let text = |value: laravel::Result<String>| value.map(Json::from);
    let time =
        |value: laravel::Result<DateTime>| value.map(|time| Json::from(time.strftime("%Y-%m-%d %H:%M:%S").to_string()));

    Ok(match row {
        AnyRow::MySql(native) => {
            let name = native.column(index).name().to_owned();
            let raw = native.try_get_raw(index)?;
            if raw.is_null() {
                return Ok((name, Json::Null));
            }
            let type_name = raw.type_info().name().to_owned();
            let value = if type_name == "YEAR" {
                // mysqlnd hands YEAR columns over as strings.
                Json::from(row.try_get::<i64>(index)?.to_string())
            } else if type_name.contains("INT") || type_name == "BOOLEAN" {
                if type_name.contains("UNSIGNED") {
                    Json::from(row.try_get::<u64>(index)?)
                } else {
                    Json::from(row.try_get::<i64>(index)?)
                }
            } else if type_name == "FLOAT" || type_name == "DOUBLE" {
                Json::from(row.try_get::<f64>(index)?)
            } else if type_name == "DATETIME" || type_name == "TIMESTAMP" {
                time(row.try_get::<DateTime>(index))?
            } else if type_name == "DECIMAL" {
                Json::from(row.try_get::<laravel::numeric::Decimal>(index)?.to_string())
            } else {
                text(row.try_get::<String>(index))?
            };
            (name, value)
        }
        AnyRow::Postgres(native) => {
            let name = native.column(index).name().to_owned();
            let raw = native.try_get_raw(index)?;
            if raw.is_null() {
                return Ok((name, Json::Null));
            }
            let type_name = raw.type_info().name().to_owned();
            let value = match type_name.as_str() {
                "BOOL" => Json::from(row.try_get::<bool>(index)?),
                "INT2" | "INT4" | "INT8" => Json::from(row.try_get::<i64>(index)?),
                "FLOAT4" | "FLOAT8" => Json::from(row.try_get::<f64>(index)?),
                "NUMERIC" => Json::from(row.try_get::<laravel::numeric::Decimal>(index)?.to_string()),
                "TIMESTAMP" => time(row.try_get::<DateTime>(index))?,
                _ => text(row.try_get::<String>(index))?,
            };
            (name, value)
        }
        AnyRow::Sqlite(native) => {
            let name = native.column(index).name().to_owned();
            let raw = native.try_get_raw(index)?;
            if raw.is_null() {
                return Ok((name, Json::Null));
            }
            // The value's storage class, not the column's declared type, as PDO reads it.
            let value = match raw.type_info().name() {
                "INTEGER" | "BOOLEAN" | "INT8" => Json::from(row.try_get::<i64>(index)?),
                "REAL" => Json::from(row.try_get::<f64>(index)?),
                _ => text(row.try_get::<String>(index))?,
            };
            (name, value)
        }
        _ => return Err(laravel::Error::msg("an unsupported database")),
    })
}
