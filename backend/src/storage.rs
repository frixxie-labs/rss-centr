use thiserror::Error;

/// A failed database operation or a requested record that does not exist.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("{context}")]
    Database {
        context: String,
        #[source]
        source: sqlx::Error,
    },
    #[error("{0}")]
    NotFound(String),
    #[error("invalid embedding for feed_item_id={feed_item_id}: empty or degenerate vector")]
    InvalidEmbedding { feed_item_id: i64 },
    #[error("title index count was negative: {0}")]
    NegativeCount(i64),
}

impl StorageError {
    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            Self::NotFound(_)
                | Self::Database {
                    source: sqlx::Error::RowNotFound,
                    ..
                }
        )
    }
}

pub type Result<T, E = StorageError> = std::result::Result<T, E>;

/// Attaches a description to a failed database call.
pub trait DbContext<T> {
    fn db_context<C: Into<String>>(self, context: impl FnOnce() -> C) -> Result<T>;
}

impl<T> DbContext<T> for std::result::Result<T, sqlx::Error> {
    fn db_context<C: Into<String>>(self, context: impl FnOnce() -> C) -> Result<T> {
        self.map_err(|source| StorageError::Database {
            context: context().into(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_rows_and_typed_not_found_are_not_found() {
        let missing: Result<()> = Err(sqlx::Error::RowNotFound).db_context(|| "missing item");
        assert!(missing.unwrap_err().is_not_found());
        assert!(StorageError::NotFound("no feed".into()).is_not_found());
    }

    #[test]
    fn other_database_errors_are_not_not_found() {
        let error: Result<()> =
            Err(sqlx::Error::Protocol("no route to host".into())).db_context(|| "failed");
        let error = error.unwrap_err();
        assert!(!error.is_not_found());
        assert_eq!(error.to_string(), "failed");
    }
}
