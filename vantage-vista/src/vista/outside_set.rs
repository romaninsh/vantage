//! A write refused for falling outside the set names the vista, not the
//! physical table the shell reads: the vista's name is the key a caller knows.

use vantage_core::{Context, ErrorKind, Result, VantageError};

use super::Vista;

impl Vista {
    /// `result`, its error naming this vista when it carries `outside_set`.
    /// An error that carries it itself has its `outside_set` and `table`
    /// context set to the vista's name in place. One that carries it deeper
    /// in its source chain is re-raised with the same kind and message,
    /// the original as its source.
    pub(super) fn naming_set<T>(&self, result: Result<T>) -> Result<T> {
        result.map_err(|mut error| {
            let quoted = format!("{:?}", self.name());
            if error.context.contains_key("outside_set") {
                rename(&mut error, quoted);
                return error;
            }
            if !deeper_marker(&error) {
                return error;
            }
            let mut named = VantageError::new(
                error.message(),
                error.location().unwrap_or_default().to_string(),
            );
            named.context = error.context.clone();
            named
                .context
                .insert("outside_set".to_string(), quoted.clone());
            if named.context.contains_key("table") {
                named.context.insert("table".to_string(), quoted);
            }
            named = match error.kind() {
                ErrorKind::NotFound => named.mark_not_found(),
                ErrorKind::Conflict => named.mark_conflict(),
                _ => named,
            };
            Err::<(), _>(error).context(named).unwrap_err()
        })
    }
}

fn rename(error: &mut VantageError, quoted: String) {
    error
        .context
        .insert("outside_set".to_string(), quoted.clone());
    if error.context.contains_key("table") {
        error.context.insert("table".to_string(), quoted);
    }
}

fn deeper_marker(error: &VantageError) -> bool {
    let mut current = std::error::Error::source(error);
    while let Some(link) = current {
        if link
            .downcast_ref::<VantageError>()
            .is_some_and(|e| e.context.contains_key("outside_set"))
        {
            return true;
        }
        current = link.source();
    }
    false
}
