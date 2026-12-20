use clap::Subcommand;
use ravel::{repository::Repository, shared_pool::SharedPool};
use serde_json::json;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

// Keep the maintenance argument builders out of the large derived
// root command frame. Debug grammar construction has a 1 MiB stack gate.
#[cfg(unix)]
#[derive(clap::Args)]
pub(super) struct CompactLooseArgs {
    path: PathBuf,
    #[arg(long)]
    expect_pool: uuid::Uuid,
    #[arg(long)]
    expect_root_set: ravel::object::ObjectId,
    #[arg(long)]
    expect_pack: ravel::object::ObjectId,
    #[arg(long, required = true)]
    blob: Vec<ravel::object::ObjectId>,
    /// Remove only the duplicate loose names; the checked pack is retained.
    #[arg(long)]
    apply: bool,
}

#[cfg(unix)]
#[derive(clap::Args)]
pub(super) struct QuarantinePackArgs {
    path: PathBuf,
    #[arg(long)]
    expect_pool: uuid::Uuid,
    #[arg(long)]
    expect_root_set: ravel::object::ObjectId,
    #[arg(long)]
    pack: ravel::object::ObjectId,
    /// Apply only this exact plan. The quarantined pack is never deleted.
    #[arg(long)]
    expect_plan: Option<ravel::object::ObjectId>,
}

#[cfg(unix)]
#[derive(clap::Args)]
pub(super) struct ReleaseQuarantineArgs {
    path: PathBuf,
    #[arg(long)]
    expect_pool: uuid::Uuid,
    #[arg(long)]
    expect_root_set: ravel::object::ObjectId,
    #[arg(long)]
    pack: ravel::object::ObjectId,
    /// Release only this exact archived copy; omit to preview.
    #[arg(long)]
    expect_plan: Option<ravel::object::ObjectId>,
}

#[cfg(unix)]
#[derive(clap::Args)]
pub(super) struct ReleaseUnseenPackArgs {
    path: PathBuf,
    #[arg(long)]
    expect_pool: uuid::Uuid,
    #[arg(long)]
    expect_root_set: ravel::object::ObjectId,
    #[arg(long)]
    pack: ravel::object::ObjectId,
    #[arg(long)]
    backup: PathBuf,
    /// Explicit backup-compatible subset that should stay in the live pool.
    #[arg(long)]
    survivor_pack: Option<PathBuf>,
    /// Authorize this exact release; omit to preview without changing storage.
    #[arg(long)]
    expect_plan: Option<ravel::object::ObjectId>,
}

#[derive(Subcommand)]
pub(super) enum PoolCommand {
    /// Create an independent shared pool with a durable enrollment ledger.
    Init {
        path: PathBuf,
        /// Use a new reader-format fence for cooperating maintenance checks.
        #[arg(long)]
        guarded: bool,
    },
    /// Observe a guarded pool's exclusive availability without mutating it.
    MaintenanceCheck {
        path: PathBuf,
        #[arg(long)]
        expect: uuid::Uuid,
    },
    /// Deep guarded inventory of exact roots, loose objects, and pack routes; deletes nothing.
    MaintenancePlan {
        path: PathBuf,
        #[arg(long)]
        expect_pool: uuid::Uuid,
        /// Require this frozen root-set receipt instead of just reporting the current one.
        #[arg(long)]
        expect_root_set: Option<ravel::object::ObjectId>,
        /// Optional maximum number of loose unseen objects to describe.
        #[arg(long, default_value_t = 0)]
        top_unseen: usize,
    },
    /// Preview or retire exact redundant loose Blobs from a guarded pool (Unix).
    #[cfg(unix)]
    CompactLoose(CompactLooseArgs),
    /// Preview or quarantine one completely superseded guarded pack (Unix).
    #[cfg(unix)]
    QuarantinePack(QuarantinePackArgs),
    /// Preview or release a guarded quarantine only after proving all archived data survives (Unix).
    #[cfg(unix)]
    ReleaseQuarantine(ReleaseQuarantineArgs),
    /// Retire a guarded pack against an independent backup and optional survivor subset (Unix).
    #[cfg(unix)]
    ReleaseUnseenPack(ReleaseUnseenPackArgs),
    /// Reversibly quarantine exact loose Blobs absent from every guarded root (Unix).
    #[cfg(unix)]
    QuarantineLoose {
        path: PathBuf,
        #[arg(long)]
        expect_pool: uuid::Uuid,
        #[arg(long)]
        expect_root_set: ravel::object::ObjectId,
        #[arg(long, required = true)]
        blob: Vec<ravel::object::ObjectId>,
        /// Apply only this exact selection. Omit to preview.
        #[arg(long)]
        expect_plan: Option<ravel::object::ObjectId>,
    },
    /// Restore the exact loose names from a guarded quarantine (Unix).
    #[cfg(unix)]
    RestoreLooseQuarantine {
        path: PathBuf,
        #[arg(long)]
        expect_pool: uuid::Uuid,
        #[arg(long)]
        plan: ravel::object::ObjectId,
    },
    /// Export a completed loose quarantine as a standalone verified compact Blob pack (Unix).
    #[cfg(unix)]
    ExportLooseQuarantine {
        path: PathBuf,
        #[arg(long)]
        expect_pool: uuid::Uuid,
        #[arg(long)]
        plan: ravel::object::ObjectId,
        #[arg(long)]
        into: PathBuf,
    },
    /// Release local quarantine names only against a verified independent backup (Unix).
    #[cfg(unix)]
    ReleaseLooseQuarantine {
        path: PathBuf,
        #[arg(long)]
        expect_pool: uuid::Uuid,
        #[arg(long)]
        expect_root_set: ravel::object::ObjectId,
        #[arg(long)]
        plan: ravel::object::ObjectId,
        #[arg(long)]
        backup: PathBuf,
        /// Require this exact exported pack to remove local names; omit to preview.
        #[arg(long)]
        expect_backup: Option<ravel::object::ObjectId>,
    },
    /// List repository enrollments without changing any objects or refs.
    Status { path: PathBuf },
    /// Rebind the selected repository to its same relocated shared pool; never removes storage.
    Rebind {
        path: PathBuf,
        #[arg(long)]
        expect: uuid::Uuid,
    },
    /// Build a separate recovery image containing the exact enrolled root closure.
    Checkpoint {
        path: PathBuf,
        /// Hold the named format-4 guarded source exclusively; supports wide enrollment.
        #[arg(long)]
        expect_pool: Option<uuid::Uuid>,
        #[arg(long)]
        into: PathBuf,
        #[arg(long)]
        expect_root_set: ravel::object::ObjectId,
        /// Use immutable packs in the inert checkpoint.
        #[arg(long)]
        packed: bool,
        /// Keep large metadata closure in disjoint immutable groups.
        #[arg(long, requires = "packed")]
        group_metadata: bool,
        /// Override the 2 GiB decoded checkpoint budget.
        #[arg(long)]
        byte_budget: Option<u64>,
    },
    /// Deeply verify an independent retained pool checkpoint.
    VerifyCheckpoint {
        path: PathBuf,
        /// Independently admit this many decoded bytes before opening the image.
        #[arg(long)]
        byte_budget: Option<u64>,
    },
    /// Check a pinned checkpoint against every current enrolled repository without moving data.
    CheckRecovery {
        source: PathBuf,
        checkpoint: PathBuf,
        /// Hold the named format-4 guarded source exclusively; supports wide enrollment.
        #[arg(long)]
        expect_pool: Option<uuid::Uuid>,
        #[arg(long)]
        expect_checkpoint: ravel::object::ObjectId,
        /// Independently admit this many decoded bytes before opening the image.
        #[arg(long)]
        byte_budget: Option<u64>,
    },
    /// Recover an offline pool checkpoint into a fresh alternative directory.
    RecoverCheckpoint {
        path: PathBuf,
        #[arg(long)]
        into: PathBuf,
        #[arg(long)]
        expect_checkpoint: ravel::object::ObjectId,
        /// Install a writable compact pool with a newer-format reader boundary.
        #[arg(long)]
        packed_live: bool,
        /// Install the opt-in guarded reader format, preserving exact content.
        #[arg(long, conflicts_with = "packed_live")]
        guarded_live: bool,
        /// Keep guarded Blob bodies in checked packs instead of rebuilding loose copies.
        #[arg(long, requires = "guarded_live")]
        pack_blobs: bool,
        /// Use grouped metadata for compact or guarded packed recovery when worthwhile.
        #[arg(long)]
        group_metadata: bool,
        /// Copy a checked identical compact Blob pack instead of re-encoding it.
        #[arg(long, requires = "packed_live")]
        reuse_image_blob_pack: bool,
        /// Independently admit this many decoded bytes before opening the image.
        #[arg(long)]
        byte_budget: Option<u64>,
    },
    /// Observe unpublished large Blob stages in the active repository's pool.
    LooseStaging {
        /// Remove only managed unpublished stages while excluding all current writers.
        #[arg(long)]
        cleanup: bool,
    },
    /// Inspect physical storage and observed roots, without reclaiming objects.
    Audit {
        path: PathBuf,
        #[arg(long)]
        deep: bool,
        /// Capture registered repository roots while reserving their metadata writers.
        #[arg(long)]
        freeze_roots: bool,
        /// Refuse if the newly captured registered root set differs from this receipt.
        #[arg(long, requires = "freeze_roots")]
        expect_root_set: Option<ravel::object::ObjectId>,
        /// List at most N loose files unseen from the captured roots; never remove them.
        #[arg(long, requires_all = ["deep", "freeze_roots"])]
        top_unseen: Option<usize>,
    },
}
pub(super) fn run(cli: &crate::Cli, command: &PoolCommand) -> io::Result<()> {
    #[cfg(unix)]
    if let PoolCommand::QuarantinePack(QuarantinePackArgs {
        path,
        expect_pool,
        expect_root_set,
        pack,
        expect_plan,
    }) = command
    {
        let receipt = SharedPool::quarantine_guarded_pack(
            path,
            *expect_pool,
            *expect_root_set,
            *pack,
            *expect_plan,
        )?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"pack_quarantine":receipt}))
        } else {
            writeln!(out, "Exact plan: {}", receipt.plan)?;
            if receipt.applied {
                writeln!(
                    out,
                    "Pack {} retained at {}; current routes and object IDs are unchanged.",
                    receipt.pack, receipt.archived_name
                )
            } else {
                writeln!(
                    out,
                    "Pack {}: {} legacy locators to preserve. No files moved.",
                    receipt.pack, receipt.moved_legacy_locators
                )
            }
        };
    }

    #[cfg(unix)]
    {
        let affected = match command {
            PoolCommand::QuarantineLoose {
                path,
                expect_pool,
                expect_root_set,
                blob,
                expect_plan,
            } => Some(SharedPool::quarantine_unseen_loose_blobs(
                path,
                *expect_pool,
                *expect_root_set,
                blob.clone(),
                *expect_plan,
            )?),
            PoolCommand::RestoreLooseQuarantine {
                path,
                expect_pool,
                plan,
            } => Some(SharedPool::restore_quarantined_loose_blobs(
                path,
                *expect_pool,
                *plan,
            )?),
            _ => None,
        };
        if let Some(receipt) = affected {
            let mut out = io::stdout().lock();
            return if cli.json {
                writeln!(out, "{}", json!({"schema":1,"loose_quarantine":receipt}))
            } else {
                writeln!(out, "Exact loose quarantine plan: {}", receipt.plan)?;
                writeln!(
                    out,
                    "{} selected, {} live loose names, {} archived names",
                    receipt.selected, receipt.active_loose_names, receipt.archived_names
                )
            };
        }
    }

    #[cfg(unix)]
    if let PoolCommand::ExportLooseQuarantine {
        path,
        expect_pool,
        plan,
        into,
    } = command
    {
        let receipt = SharedPool::export_loose_quarantine(path, *expect_pool, *plan, into)?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"loose_quarantine_backup":receipt})
            )
        } else {
            writeln!(
                out,
                "Verified backup {}: {} Blob records, {} stored bytes.",
                receipt.pack, receipt.blobs, receipt.bytes
            )
        };
    }

    #[cfg(unix)]
    if let PoolCommand::ReleaseLooseQuarantine {
        path,
        expect_pool,
        expect_root_set,
        plan,
        backup,
        expect_backup,
    } = command
    {
        let receipt = SharedPool::release_loose_quarantine(
            path,
            *expect_pool,
            *plan,
            *expect_root_set,
            backup,
            *expect_backup,
        )?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"loose_quarantine_release":receipt})
            )
        } else {
            writeln!(
                out,
                "Exact backup {}: {} local names removed, {} still archived.",
                receipt.backup, receipt.removed_names, receipt.archived_names
            )
        };
    }

    #[cfg(unix)]
    if let PoolCommand::ReleaseUnseenPack(ReleaseUnseenPackArgs {
        path,
        expect_pool,
        expect_root_set,
        pack,
        backup,
        survivor_pack,
        expect_plan,
    }) = command
    {
        let receipt = SharedPool::release_unseen_pack_with_survivors(
            path,
            *expect_pool,
            *expect_root_set,
            *pack,
            backup,
            survivor_pack.as_deref(),
            *expect_plan,
        )?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                serde_json::json!({"schema": 1, "unseen_pack_release": receipt})
            )
        } else {
            writeln!(
                out,
                "{} pack {} ({} bytes), plan {}.",
                if receipt.released {
                    "Released"
                } else {
                    "Preview"
                },
                receipt.pack,
                receipt.bytes,
                receipt.plan
            )
        };
    }

    #[cfg(unix)]
    if let PoolCommand::ReleaseQuarantine(ReleaseQuarantineArgs {
        path,
        expect_pool,
        expect_root_set,
        pack,
        expect_plan,
    }) = command
    {
        let receipt = SharedPool::release_guarded_quarantine(
            path,
            *expect_pool,
            *expect_root_set,
            *pack,
            *expect_plan,
        )?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"pack_quarantine_release":receipt})
            )
        } else {
            writeln!(out, "Exact release plan: {}", receipt.plan)?;
            writeln!(
                out,
                "Archive {}: {} stored bytes, {} Blobs preserved. Release {}.",
                receipt.pack,
                receipt.archived_bytes,
                receipt.preserved_blobs,
                if receipt.released {
                    "complete"
                } else {
                    "not applied"
                }
            )
        };
    }

    #[cfg(unix)]
    if let PoolCommand::CompactLoose(CompactLooseArgs {
        path,
        expect_pool,
        expect_root_set,
        expect_pack,
        blob,
        apply,
    }) = command
    {
        let receipt = SharedPool::compact_guarded_loose_blobs(
            path,
            *expect_pool,
            *expect_root_set,
            *expect_pack,
            blob.clone(),
            *apply,
        )?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"loose_compaction":receipt}))
        } else {
            writeln!(
                out,
                "{} {} exact duplicate loose files ({} bytes); {} already pack-only. Pack {} retained.",
                if *apply { "Removed" } else { "Found" },
                receipt.redundant_loose_files,
                receipt.redundant_loose_bytes,
                receipt.already_packed,
                receipt.pack,
            )
        };
    }

    if let PoolCommand::MaintenancePlan {
        path,
        expect_pool,
        expect_root_set,
        top_unseen,
    } = command
    {
        let plan = SharedPool::inspect_guarded(path, *expect_pool, *expect_root_set, *top_unseen)?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"maintenance_inventory":plan,"lease_retained":false})
            )
        } else {
            let retained = plan
                .packed
                .as_ref()
                .map_or(plan.retained_objects_observed, |report| {
                    report.distinct_retained_objects_observed
                });
            writeln!(
                out,
                "Guarded inventory verified {} registered repositories and observed {} retained objects.",
                plan.registered, retained
            )?;
            if let Some(bytes) = plan.loose_file_bytes_unseen_in_observed_roots {
                writeln!(
                    out,
                    "Loose bytes outside the exact retained roots: {bytes}."
                )?;
            }
            if let Some(census) = plan
                .packed
                .as_ref()
                .and_then(|packs| packs.physical.inactive_pack_routes.as_ref())
            {
                writeln!(
                    out,
                    "Packs with no active routes: {} ({} bytes, {} legacy locators).",
                    census.whole_packs, census.file_bytes, census.legacy_locators
                )?;
            }
            writeln!(
                out,
                "No files removed; the exclusive lease has been released."
            )
        };
    }
    if let PoolCommand::MaintenanceCheck { path, expect } = command {
        SharedPool::check_maintenance_idle(path, *expect)?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"pool":expect,"idle_observed":true,"lease_retained":false})
            )
        } else {
            writeln!(
                out,
                "Guarded pool {expect} was idle at observation. No lease remains held."
            )
        };
    }
    if let PoolCommand::LooseStaging { cleanup } = command {
        let repo = crate::repository_at(cli)?;
        let report = repo.pool().inspect_loose_staging(*cleanup)?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"loose_staging":report}))
        } else {
            writeln!(
                out,
                "{} staged files ({} bytes); {} unrecognized; {} removed ({} bytes).",
                report.staged_files,
                report.staged_bytes,
                report.unrecognized_entries,
                report.removed_files,
                report.removed_bytes
            )
        };
    }
    if let PoolCommand::CheckRecovery {
        source,
        checkpoint,
        expect_checkpoint,
        byte_budget,
        expect_pool,
    } = command
    {
        let result = if let Some(pool) = expect_pool {
            SharedPool::check_guarded_recovery_source(
                source,
                *pool,
                checkpoint,
                *expect_checkpoint,
                *byte_budget,
            )?
        } else {
            SharedPool::open(source)?.check_retained_recovery_with_budget(
                checkpoint,
                *expect_checkpoint,
                *byte_budget,
            )?
        };
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"recovery_check":result}))
        } else {
            writeln!(
                out,
                "Checkpoint {} covers all {} current typed roots across {} repositories. No bindings changed.",
                result.checkpoint.checkpoint,
                result.observed_typed_roots,
                result.checkpoint.repositories
            )
        };
    }
    let checkpoint = match command {
        PoolCommand::Checkpoint {
            path,
            into,
            expect_root_set,
            expect_pool,
            packed,
            group_metadata,
            byte_budget,
        } => {
            let options = ravel::shared_pool::PoolCheckpointOptions {
                packed: *packed,
                group_metadata: *group_metadata,
                byte_budget: *byte_budget,
            };
            Some(if let Some(pool) = expect_pool {
                SharedPool::checkpoint_guarded_source(path, *pool, into, *expect_root_set, options)?
            } else {
                SharedPool::open(path)?.checkpoint_retained_with_options(
                    into,
                    *expect_root_set,
                    options,
                )?
            })
        }
        PoolCommand::VerifyCheckpoint { path, byte_budget } => Some(
            SharedPool::verify_retained_checkpoint_with_budget(path, *byte_budget)?,
        ),
        PoolCommand::RecoverCheckpoint {
            path,
            into,
            expect_checkpoint,
            packed_live,
            guarded_live,
            pack_blobs,
            group_metadata,
            reuse_image_blob_pack,
            byte_budget,
        } => Some(if *pack_blobs {
            SharedPool::recover_retained_checkpoint_guarded_packed_with_metadata(
                path,
                into,
                *expect_checkpoint,
                *byte_budget,
                *group_metadata,
            )?
        } else if *guarded_live {
            if *group_metadata {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "grouped guarded recovery requires --pack-blobs",
                ));
            }
            SharedPool::recover_retained_checkpoint_guarded(
                path,
                into,
                *expect_checkpoint,
                *byte_budget,
            )?
        } else {
            SharedPool::recover_retained_checkpoint_reusing_image_pack(
                path,
                into,
                *expect_checkpoint,
                ravel::shared_pool::PoolRecoveryOptions {
                    packed_live: *packed_live,
                    group_metadata: *group_metadata,
                    byte_budget: *byte_budget,
                },
                *reuse_image_blob_pack,
            )?
        }),
        _ => None,
    };
    if let Some(checkpoint) = checkpoint {
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"checkpoint":checkpoint}))
        } else {
            if let Some(format) = checkpoint.installed_pool_format {
                writeln!(
                    out,
                    "Installed shared-pool format {format}; rebind each repository explicitly."
                )?;
            }
            writeln!(
                out,
                "Verified checkpoint {}: {} retained objects across {} repositories ({} bytes).",
                checkpoint.checkpoint,
                checkpoint.objects,
                checkpoint.repositories,
                checkpoint.payload_bytes
            )
        };
    }
    if let PoolCommand::Rebind { path, expect } = command {
        let from = cli.at.as_deref().unwrap_or_else(|| Path::new("."));
        let result = Repository::rebind_shared_pool(from, path, *expect)?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(out, "{}", json!({"schema":1,"rebinding":result}))
        } else {
            writeln!(
                out,
                "Verified pool {} at {} ({} retained objects; binding {}).",
                result.pool,
                result.path.display(),
                result.verified_retained_objects,
                if result.changed {
                    "updated"
                } else {
                    "unchanged"
                }
            )
        };
    }
    if let PoolCommand::Audit {
        path,
        deep,
        freeze_roots,
        expect_root_set,
        top_unseen,
    } = command
    {
        let pool = SharedPool::open(path)?;
        let audit = if let Some(limit) = top_unseen {
            pool.audit_frozen_largest_unseen_at(*limit, *expect_root_set)?
        } else if let Some(expected) = expect_root_set {
            pool.audit_frozen_roots_at(*deep, *expected)?
        } else if *freeze_roots {
            pool.audit_frozen_roots(*deep)?
        } else {
            pool.audit(*deep)?
        };
        let mut out = io::stdout().lock();
        if cli.json {
            return writeln!(out, "{}", json!({"schema":1,"advisory":true,"audit":audit}));
        }
        writeln!(
            out,
            "Shared pool {}: {} loose objects, {} loose-file bytes",
            audit.pool, audit.physical_objects, audit.object_file_bytes
        )?;
        writeln!(
            out,
            "Observed {} of {} repositories, {} retained loose objects ({} file bytes)",
            audit.observed,
            audit.registered,
            audit.retained_objects_observed,
            audit.retained_loose_file_bytes_observed
        )?;
        if let (Some(count), Some(bytes)) = (
            audit.objects_unseen_in_observed_roots,
            audit.loose_file_bytes_unseen_in_observed_roots,
        ) {
            writeln!(
                out,
                "{} loose files were unseen from those roots ({} file bytes, not a removal estimate).",
                count, bytes
            )?;
        }
        if let Some(roots) = &audit.frozen_root_capture {
            writeln!(
                out,
                "Captured {} typed roots ({}) while reserving registered writers ({} μs); the physical scan ran after release.",
                roots.typed_roots, roots.root_set, roots.writer_reservation_us
            )?;
        }
        if let Some(files) = &audit.largest_unseen_loose_files {
            writeln!(
                out,
                "Largest loose files unseen from the recorded roots (not an eviction list):"
            )?;
            for file in files {
                if let Some(bytes) = file.allocated_bytes {
                    writeln!(
                        out,
                        "  {}: {} allocated bytes, {} file bytes",
                        file.object, bytes, file.file_bytes
                    )?;
                } else {
                    writeln!(out, "  {}: {} file bytes", file.object, file.file_bytes)?;
                }
            }
        }
        if let Some(group) = &audit.grouped_metadata {
            writeln!(
                out,
                "Grouped metadata: {} records ({} bytes), {} retained only in the group.",
                group.physical.records,
                group.physical.file_bytes,
                group.retained_grouped_only_observed
            )?;
        }
        if let Some(packed) = &audit.packed {
            writeln!(
                out,
                "Committed packs: {} files, {} distinct Blobs ({} records); {} retained only in packs. Unregistered entries: {}.",
                packed.physical.committed_files,
                packed.physical.distinct_blobs,
                packed.physical.record_copies,
                packed.retained_packed_only_observed,
                packed.physical.unregistered_entries
            )?;
            if let Some(unlisted) = &packed.physical.unlisted_named_packs {
                writeln!(
                    out,
                    "Outside the captured catalog: {} ordinary named pack files, {} file bytes; {} named entries unavailable or nonregular (not a removal estimate).",
                    unlisted.ordinary_files, unlisted.file_bytes, unlisted.unavailable_entries
                )?;
                if let Some(bytes) = unlisted.allocated_bytes {
                    writeln!(
                        out,
                        "Unlisted ordinary named packs: {bytes} allocated bytes."
                    )?;
                }
                if let Some(file) = &unlisted.largest {
                    if let Some(blocks) = file.allocated_bytes {
                        writeln!(
                            out,
                            "Largest observed unlisted pack: {} ({} allocated bytes, {} file bytes).",
                            file.name, blocks, file.file_bytes,
                        )?;
                    } else {
                        writeln!(
                            out,
                            "Largest observed unlisted pack: {} ({} file bytes).",
                            file.name, file.file_bytes
                        )?;
                    }
                }
            }
            if let Some(roles) = &packed.physical.packed_route_roles {
                writeln!(
                    out,
                    "Packed record bytes by route: both {}, active only {}, legacy only {}, neither {} (not a removal estimate).",
                    roles.active_and_legacy.framed_bytes,
                    roles.active_only.framed_bytes,
                    roles.legacy_only.framed_bytes,
                    roles.neither.framed_bytes
                )?;
            }
            if packed.physical.relocated_blobs != 0 {
                writeln!(
                    out,
                    "{} Blob routes use replacement packs; prior copies are retained.",
                    packed.physical.relocated_blobs
                )?;
            }
            writeln!(
                out,
                "Distinct retained objects observed: {}. Unseen-object estimates withheld in packed mode.",
                packed.distinct_retained_objects_observed
            )?;
        }
        return writeln!(out, "Advisory only. No objects were removed.");
    }
    let pool = match command {
        PoolCommand::Init { path, guarded } => {
            if *guarded {
                SharedPool::initialize_guarded(path)?
            } else {
                SharedPool::initialize(path)?
            }
        }
        PoolCommand::Status { path } => SharedPool::open(path)?,
        #[cfg(unix)]
        PoolCommand::CompactLoose(..)
        | PoolCommand::QuarantinePack(..)
        | PoolCommand::ReleaseQuarantine(..)
        | PoolCommand::ReleaseUnseenPack(..)
        | PoolCommand::QuarantineLoose { .. }
        | PoolCommand::RestoreLooseQuarantine { .. }
        | PoolCommand::ExportLooseQuarantine { .. }
        | PoolCommand::ReleaseLooseQuarantine { .. } => unreachable!(),
        PoolCommand::Audit { .. }
        | PoolCommand::Rebind { .. }
        | PoolCommand::Checkpoint { .. }
        | PoolCommand::VerifyCheckpoint { .. }
        | PoolCommand::CheckRecovery { .. }
        | PoolCommand::RecoverCheckpoint { .. }
        | PoolCommand::LooseStaging { .. }
        | PoolCommand::MaintenanceCheck { .. }
        | PoolCommand::MaintenancePlan { .. } => unreachable!(),
    };
    let members = pool.members()?;
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(
            out,
            "{}",
            json!({"schema":1,"pool":{"id":pool.id(),"root":pool.root(),"members":members}})
        )
    } else {
        writeln!(out, "Shared pool {}: {}", pool.id(), pool.root().display())?;
        for m in members {
            writeln!(out, "{} {}", m.repository, m.root.display())?;
        }
        Ok(())
    }
}
