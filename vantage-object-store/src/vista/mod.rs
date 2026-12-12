//! A bucket prefix as a [`Vista`](vantage_vista::Vista): the table spec,
//! its factory, the table the native actions use, and the shell.

mod factory;
mod shell;
mod source;
mod spec;

pub use factory::ObjectStoreVistaFactory;
pub use source::ObjectTable;
pub use spec::{KeyPrefix, ObjectTableSpec};
