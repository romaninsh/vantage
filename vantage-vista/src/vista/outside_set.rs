//! A write refused for falling outside the set names the vista, not the
//! physical table the shell reads: the vista's name is the key a caller knows.

use vantage_core::{Result, VantageError};

use super::Vista;

impl Vista {
    /// `result`, its error naming this vista when it, or an error in its
    /// source chain, carries `outside_set`: the outer error's `outside_set`
    /// and `table` context are set to the vista's name in place, so its kind
    /// (`Forbidden` included) and its source chain stay as they were.
    pub(super) fn naming_set<T>(&self, result: Result<T>) -> Result<T> {
        result.map_err(|mut error| {
            if error.context.contains_key("outside_set") || deeper_marker(&error) {
                rename(&mut error, format!("{:?}", self.name()));
            }
            error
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
