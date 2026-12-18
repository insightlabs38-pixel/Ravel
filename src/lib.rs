pub mod context;
pub mod diff;
pub mod format;
pub mod git_exchange;
pub mod graph;
pub mod history;
pub mod index;
pub mod io;
pub mod journal;
pub mod materialize;
pub mod merge;
#[cfg(unix)]
pub mod merge_state;
pub mod object;
pub mod operations;
pub mod path;
pub mod pool;
pub mod project;
pub mod project_manifest;
pub mod refs;
pub mod repository;
pub mod restore;
pub mod selector;
pub mod status;
pub mod tags;
pub mod transition;
pub mod verify;
pub mod workspace;

#[cfg(unix)]
mod checkout;

pub mod text_diff;
