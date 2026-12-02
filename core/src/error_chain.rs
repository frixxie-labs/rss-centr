//! Formats an error together with all of its sources.

use std::error::Error;
use std::fmt;

/// Displays an error and its source chain as `outer: inner: root`.
///
/// Error messages should therefore not repeat their source, so the chain does
/// not print it twice.
pub struct ErrorChain<'a>(pub &'a (dyn Error + 'static));

impl fmt::Display for ErrorChain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)?;
        let mut source = self.0.source();
        while let Some(error) = source {
            write!(f, ": {error}")?;
            source = error.source();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use thiserror::Error;

    use super::*;

    #[derive(Debug, Error)]
    #[error("root cause")]
    struct Root;

    #[derive(Debug, Error)]
    #[error("middle")]
    struct Middle(#[source] Root);

    #[derive(Debug, Error)]
    #[error("outer")]
    struct Outer(#[source] Middle);

    #[test]
    fn displays_every_source_in_order() {
        let error = Outer(Middle(Root));
        assert_eq!(ErrorChain(&error).to_string(), "outer: middle: root cause");
    }

    #[test]
    fn displays_an_error_without_sources_as_is() {
        assert_eq!(ErrorChain(&Root).to_string(), "root cause");
    }
}
