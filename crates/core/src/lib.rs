//! Everything in Ropewalk that does not need a window.

pub mod address;
pub mod book;
mod files;
pub mod known_hosts;
pub mod layout;
pub mod rows;
pub mod session;
pub mod settings;
pub mod storage;
mod text;
pub mod tree;

pub use address::{AddressError, Target, check_host, check_user};
