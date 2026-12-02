//! The pagination strategies (app/Repositories/Pagination). Ports
//! tests/Unit/Repositories/Pagination/*: walking every cursor page returns every row in sort
//! order, including NULLs, mixed directions and aliases; the previous cursor goes back; offset
//! pages break ties by id; and the resolver picks the strategy by the `cursor` parameter.

use app::models::{Album, Song};
use app::queries::songs;
use app::repositories::pagination::{self, Cursor, Page, SortKey, Strategy};
use laravel::db::{self, Builder};
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::json;

/// CursorStrategyTest's songs: repeated titles, NULL years and empty titles.
async fn seed() -> laravel::Result<()> {
    let album = Album::factory().create().await?;
    let rows: [(&str, Option<i32>, Option<&str>); 11] = [
        ("Alpha", None, None),
        ("Alpha", Some(2001), None),
        ("Alpha", None, None),
        ("Bravo", Some(1999), None),
        ("Bravo", Some(2001), None),
        ("Charlie", None, None),
        ("Delta", Some(1999), None),
        ("Delta", Some(2001), None),
        ("Echo", None, None),
        ("", Some(1999), Some("/music/Zulu.mp3")),
        ("", None, Some("/music/Yankee.mp3")),
    ];
    for (title, year, path) in rows {
        match path {
            Some(path) => {
                create!(Song::factory() {
                    album: &album,
                    raw_title: title,
                    year: year,
                    path: path,
                })
                .await?
            }
            None => {
                create!(Song::factory() {
                    album: &album,
                    raw_title: title,
                    year: year,
                })
                .await?
            }
        };
    }

    Ok(())
}

fn query() -> Builder {
    songs::table()
}

async fn expected_ids(keys: &[SortKey]) -> laravel::Result<Vec<String>> {
    let mut query = keys.iter().fold(query(), |query, key| {
        let order = db::raw!(laravel::db::sqlx::AssertSqlSafe(key.expression.clone()));
        query.order_by(if key.descending { order.desc() } else { order.asc() })
    });
    let id = db::col("songs.id");
    query = query.order_by(if keys[0].descending { id.desc() } else { id.asc() });

    query.pluck("songs.id").await
}

async fn cursor_page(
    keys: &[SortKey],
    cursor: Option<String>,
    per_page: u64,
) -> laravel::Result<pagination::CursorPage<Song>> {
    let page = pagination::apply::<Song>(
        &Strategy::Cursor(cursor),
        query(),
        keys.to_vec(),
        "songs",
        "songs.id",
        per_page,
    )
    .await?;
    let Page::Cursor(page) = page else {
        panic!("a cursor strategy gives a cursor page");
    };

    Ok(page)
}

async fn walk_all_pages(keys: &[SortKey]) -> laravel::Result<Vec<String>> {
    let mut ids = Vec::new();
    let mut cursor = None;
    for _ in 0..50 {
        let page = cursor_page(keys, cursor, 2).await?;
        ids.extend(page.items.iter().map(|song| song.id.to_string()));
        cursor = page.next_cursor();
        if cursor.is_none() {
            break;
        }
    }

    Ok(ids)
}

#[laravel::test]
async fn walking_all_pages_returns_every_song_in_sort_order(_app: Application) -> laravel::Result<()> {
    seed().await?;
    let sort_orders: [(&str, &[(&str, bool)]); 6] = [
        ("single column ascending", &[("songs.title", false)]),
        ("single column descending", &[("songs.title", true)]),
        ("nullable column ascending", &[("songs.year", false)]),
        ("nullable column descending", &[("songs.year", true)]),
        (
            "multiple columns in one direction",
            &[("songs.year", false), ("songs.title", false)],
        ),
        (
            "multiple columns in mixed directions",
            &[("songs.year", true), ("songs.title", false)],
        ),
    ];

    for (name, orders) in sort_orders {
        let keys: Vec<SortKey> = orders
            .iter()
            .map(|(column, descending)| SortKey::column(column, *descending))
            .collect();
        assert_eq!(walk_all_pages(&keys).await?, expected_ids(&keys).await?, "{name}");
    }

    Ok(())
}

#[laravel::test]
async fn walking_all_pages_sorted_by_alias_returns_every_song_in_sort_order(_app: Application) -> laravel::Result<()> {
    seed().await?;
    let keys = [SortKey::alias("year_or_zero", "COALESCE(songs.year, 0)", true, true)];

    assert_eq!(walk_all_pages(&keys).await?, expected_ids(&keys).await?);

    Ok(())
}

#[laravel::test]
async fn previous_cursor_returns_the_previous_page(_app: Application) -> laravel::Result<()> {
    seed().await?;
    let keys = [SortKey::column("songs.year", false)];
    let ids =
        |page: &pagination::CursorPage<Song>| page.items.iter().map(|song| song.id.to_string()).collect::<Vec<_>>();

    let first_page = cursor_page(&keys, None, 2).await?;
    assert!(first_page.prev_cursor().is_none());
    let second_page = cursor_page(&keys, first_page.next_cursor(), 2).await?;
    let back_to_first_page = cursor_page(&keys, second_page.prev_cursor(), 2).await?;

    assert_eq!(ids(&first_page), ids(&back_to_first_page));
    // Back on the first page, there's nothing before it, and the next page is the second again.
    assert!(back_to_first_page.prev_cursor().is_none());
    assert_eq!(
        ids(&cursor_page(&keys, back_to_first_page.next_cursor(), 2).await?),
        ids(&second_page)
    );

    Ok(())
}

#[laravel::test]
async fn a_whole_number_in_a_cursor_compares_with_a_float_column(_app: Application) -> laravel::Result<()> {
    // json_encode writes 200.0 as 200, so a cursor on a whole length holds an integer.
    let album = Album::factory().create().await?;
    for length in [300.5, 200.0, 150.25, 100.0, 50.75] {
        create!(Song::factory() { album: &album, length: length }).await?;
    }
    let ids =
        |page: &pagination::CursorPage<Song>| page.items.iter().map(|song| song.id.to_string()).collect::<Vec<_>>();

    // A column, and an alias no schema describes, as an album's summed length.
    for keys in [true, false].into_iter().flat_map(|descending| {
        [
            [SortKey::column("songs.length", descending)],
            [SortKey::alias("doubled", "songs.length * 2", descending, true)],
        ]
    }) {
        assert_eq!(walk_all_pages(&keys).await?, expected_ids(&keys).await?);

        let first_page = cursor_page(&keys, None, 2).await?;
        let second_page = cursor_page(&keys, first_page.next_cursor(), 2).await?;
        let third_page = cursor_page(&keys, second_page.next_cursor(), 2).await?;
        assert_eq!(
            ids(&cursor_page(&keys, third_page.prev_cursor(), 2).await?),
            ids(&second_page)
        );
        assert_eq!(
            ids(&cursor_page(&keys, second_page.prev_cursor(), 2).await?),
            ids(&first_page)
        );
    }

    Ok(())
}

#[laravel::test]
async fn offset_pages_break_ties_by_id_so_pages_stay_stable(_app: Application) -> laravel::Result<()> {
    seed().await?;
    let keys = vec![SortKey::column("songs.title", false)];
    let mut ids = Vec::new();
    for page in 1..=3 {
        let Page::Offset(page) = pagination::apply::<Song>(
            &Strategy::Offset { page },
            query(),
            keys.clone(),
            "songs",
            "songs.id",
            5,
        )
        .await?
        else {
            panic!("an offset strategy gives an offset page");
        };
        assert_eq!(page.has_more, page.current_page < 3);
        assert_eq!(page.from(), Some((page.current_page - 1) * 5 + 1));
        ids.extend(page.items.iter().map(|song| song.id.to_string()));
    }

    assert_eq!(ids, expected_ids(&keys).await?);

    Ok(())
}

#[test]
fn the_resolver_picks_cursor_pages_when_a_cursor_is_present() {
    assert_eq!(
        Strategy::resolve(Some("eyJpZCI6MX0"), None),
        Strategy::Cursor(Some("eyJpZCI6MX0".into()))
    );
    assert_eq!(Strategy::resolve(Some(""), None), Strategy::Cursor(None));
    assert_eq!(Strategy::resolve(None, None), Strategy::Offset { page: 1 });
    assert_eq!(Strategy::resolve(None, Some("3")), Strategy::Offset { page: 3 });
    assert_eq!(Strategy::resolve(None, Some("0")), Strategy::Offset { page: 1 });
    assert_eq!(Strategy::resolve(None, Some("x")), Strategy::Offset { page: 1 });
}

/// The cursor Laravel's `Cursor::encode()` gives for these values, from the legacy app: escaped
/// slashes and non-ASCII, whole floats as integers, URL-safe base64 without padding.
#[test]
fn cursors_encode_and_decode_as_laravel_does() {
    let php = "eyJzb25ncy50aXRsZV9zb3J0IjoiQ2FmXHUwMGU5XC9cdTAwZGNuXHUwMGVmIFx1ZDgzZFx1ZGUwMCIsInNvbmdzLmxlbmd0aCI6MTAsInNvbmdzLnRyYWNrIjozLCJzb25ncy55ZWFyIjpudWxsLCJmYXZvcml0ZSI6dHJ1ZSwic29uZ3MuaWQiOiIwMTk4LWFiIiwiX3BvaW50c1RvTmV4dEl0ZW1zIjpmYWxzZX0";
    let cursor = Cursor {
        parameters: vec![
            ("songs.title_sort".into(), json!("Café/Ünï 😀")),
            ("songs.length".into(), json!(10.0)),
            ("songs.track".into(), json!(3)),
            ("songs.year".into(), json!(null)),
            ("favorite".into(), json!(true)),
            ("songs.id".into(), json!("0198-ab")),
        ],
        points_to_next_items: false,
    };

    assert_eq!(cursor.encode(), php);

    let decoded = Cursor::decode(php).expect("PHP's cursor decodes");
    assert!(!decoded.points_to_next_items);
    assert_eq!(decoded.parameters.len(), 6);
    let title = decoded.parameters.iter().find(|(name, _)| name == "songs.title_sort");
    assert_eq!(title.map(|(_, value)| value), Some(&json!("Café/Ünï 😀")));

    // What PHP reads as no cursor at all.
    assert_eq!(Cursor::decode("not a cursor"), None);
    assert_eq!(Cursor::decode("eyJpZCI6MX0"), None); // {"id":1}, no direction
}
