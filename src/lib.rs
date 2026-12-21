pub mod artifact_lineage;
pub mod artifacts;
#[cfg(feature = "backend")]
pub mod backend_config;
#[cfg(all(feature = "backend", unix))]
pub mod backend_runtime;
pub mod backport_status;
pub mod backup_verify;
pub mod blame;
pub mod blob_pack;
pub mod bundle;
pub mod change_review;
pub mod change_sets;
pub mod change_trace;
pub mod changes;
pub mod context;
pub mod deployment;
mod deployment_events;
mod deployment_follow;
#[cfg(unix)]
pub mod dev_env;
pub mod dev_spec;
pub mod diff;
pub mod format;
pub mod git_exchange;
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, feature = "windows-host")
))]
mod gitlink_run;
pub mod graph;
pub mod history;
pub mod history_query;
#[cfg(unix)]
mod host_parallel;
#[cfg(unix)]
pub mod host_run;
pub mod patch_identity;
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, feature = "windows-host")
))]
pub use gitlink_run::{
    GitlinkRunOptions, ProjectGitlinkRunOptions, run_native_gitlink_inputs,
    run_project_gitlink_inputs,
};
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, feature = "windows-host")
))]
mod lfs_run;
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, feature = "windows-host")
))]
pub use lfs_run::{
    LfsRunOptions, ProjectLfsRunOptions, run_native_lfs_inputs, run_project_lfs_inputs,
};
#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    feature = "linux-static-policy"
))]
pub mod linux_static_policy;

#[cfg(any(unix, all(windows, feature = "windows-host")))]
mod host_task_timing;
pub mod impact;
pub mod index;
pub mod io;
#[cfg(any(unix, all(windows, feature = "windows-host")))]
mod isolated_tasks;
pub mod journal;
pub mod json_diff;
pub mod json_merge;
mod local_http;
mod local_project_remote;
pub mod local_remote;
pub mod materialize;
pub mod merge;
#[cfg(any(unix, windows))]
pub mod merge_state;
pub mod native_link;
pub mod object;
#[cfg(unix)]
mod oci;
#[cfg(unix)]
mod oci_cache;
pub mod operations;
#[cfg(any(unix, all(windows, feature = "windows-host")))]
mod owned_run;
mod pack_catalog;
pub mod patch;
pub mod path;
pub mod pipeline;
pub mod pool;
pub mod preview;
pub mod project;
#[cfg(all(feature = "backend", unix))]
mod project_backend;
pub mod toml_merge;
#[cfg(all(feature = "backend", unix))]
pub use project_backend::HealthFallback;
pub mod project_bisect;
pub mod project_blame;
pub mod project_diff;
#[cfg(unix)]
mod project_events;
pub mod project_exchange;
pub mod project_follow;
pub mod project_git_handoff;
pub mod project_history;
pub mod project_manifest;
pub mod project_manifest_delta;
mod project_pin;
#[cfg(any(unix, all(windows, feature = "windows-host")))]
pub mod project_preview;
#[cfg(unix)]
mod project_projection;
pub mod project_release;
pub mod project_rollout;
#[cfg(unix)]
pub mod project_session;
pub mod project_verify;
#[cfg(unix)]
pub mod project_watch;
pub mod project_workspace;
mod project_writable_workspace;
pub mod rebase;
pub mod refs;
pub mod release_archive;
pub mod replay;
pub mod repository;
pub mod repository_archive;
pub mod restore;
pub mod rollout_trace;
pub mod run_store;
pub mod runtime_doctor;
#[cfg(feature = "s3")]
pub mod s3_remote;
pub mod selector;
pub mod shared_pool;
#[cfg(feature = "signing")]
pub mod signing;
pub mod snapshot_identity;
pub mod snapshots;
pub mod stack_replay;
pub mod status;
pub mod tags;
#[cfg(unix)]
mod task_cache;
pub mod transition;
mod tree_review;
mod tree_transition;
mod validation;
pub mod verify;
#[cfg(all(windows, feature = "windows-host"))]
pub mod windows_pipeline;
pub mod workspace;
mod worktree_ignore;

#[cfg(any(unix, windows))]
mod checkout;

pub mod text_diff;
