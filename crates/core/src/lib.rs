//! Everything in Ropewalk that does not need a window.

pub mod address;
pub mod algorithms;
pub mod book;
pub mod broadcast;
pub mod bulk;
pub mod chain;
mod files;
pub mod highlight;
pub mod inventory;
pub mod known_hosts;
pub mod layout;
pub mod log;
pub mod netbox;
mod paint;
mod plain;
pub mod reach;
pub mod releases;
pub mod rows;
mod sealed;
pub mod session;
pub mod settings;
pub mod storage;
pub mod template;
mod text;
pub mod transfer;
pub mod tree;
pub mod vault;

pub use address::{AddressError, Target, check_host, check_user};
