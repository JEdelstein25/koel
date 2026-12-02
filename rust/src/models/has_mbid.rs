//! PHP's `HasMbid` trait and `Album::setYearIfMissing`: values from MusicBrainz fill a column
//! only while it's empty.
//!
//! A parallel scan runs several processes, each with its own copy of the record, and two of them
//! can both see the column empty in memory, so the database only takes the value while the column
//! is still `NULL`. As PHP's query builder update, this skips the write hook (no audit, no search
//! index) and sets `updated_at`.

use laravel::model::update;

use super::{Album, Artist, Song, now};
use crate::helpers::php;

macro_rules! has_mbid {
    ($($model:ident),*) => {$(
        impl $model {
            /// `setMbidIfMissing`: stores `mbid` unless it's empty or the record has one.
            ///
            /// # Errors
            ///
            /// Fails when the database fails.
            pub async fn set_mbid_if_missing(&mut self, mbid: Option<&str>) -> laravel::Result<()> {
                let Some(mbid) = mbid.filter(|mbid| php::truthy(mbid)) else {
                    return Ok(());
                };
                if self.mbid.as_deref().is_some_and(php::truthy) {
                    return Ok(());
                }

                let stored = update!($model::query().filter($model::id.eq(self.id.clone()) & $model::mbid.is_null()) {
                    mbid: Some(mbid.to_owned()),
                    updated: Some(now()),
                })
                .await?;

                if stored > 0 {
                    self.mbid = Some(mbid.to_owned());
                }

                Ok(())
            }
        }
    )*};
}

has_mbid!(Album, Artist, Song);

impl Album {
    /// `setYearIfMissing`: stores `year` unless it's empty (or zero) or the album has one.
    ///
    /// # Errors
    ///
    /// Fails when the database fails.
    pub async fn set_year_if_missing(&mut self, year: Option<i32>) -> laravel::Result<()> {
        let Some(year) = year.filter(|year| *year != 0) else {
            return Ok(());
        };
        if self.year.is_some_and(|year| year != 0) {
            return Ok(());
        }

        let stored = update!(Album::query().filter(Album::id.eq(self.id.clone()) & Album::year.is_null()) {
            year: Some(year),
            updated: Some(now()),
        })
        .await?;

        if stored > 0 {
            self.year = Some(year);
        }

        Ok(())
    }
}
