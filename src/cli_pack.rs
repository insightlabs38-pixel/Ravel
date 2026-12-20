use clap::Subcommand;
use ravel::{
    blob_pack::{BlobPack, PackEncoding},
    object::ObjectId,
};
use serde_json::json;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub(super) enum PackCommand {
    /// Pack exact Blob IDs from one native repository, leaving all loose objects intact.
    Create {
        #[arg(long)]
        into: PathBuf,
        /// Use optional compressed interchange for cold storage; default remains raw v1.
        #[arg(long)]
        compact: bool,
        #[arg(required = true)]
        blobs: Vec<ObjectId>,
    },
    /// Pack distinct Blobs from one exact commit and its native ancestry.
    FromRevision {
        #[arg(default_value = "@")]
        source: ravel::selector::Revision,
        #[arg(long)]
        into: PathBuf,
        /// Use optional compressed interchange for cold storage; default remains raw v1.
        #[arg(long)]
        compact: bool,
    },
    /// Add a complete verified Blob pack to the native read catalog. Keep all loose objects.
    Attach { pack: PathBuf },
    /// Inspect unpublished pack attachment files; never touches registered packs.
    Staging {
        /// Remove only closed, recognized files while holding the private staging lease.
        #[arg(long)]
        cleanup: bool,
    },
    /// Recombine the active routes of attached packs; keep every prior physical copy.
    Repack {
        #[arg(long = "from", required = true)]
        sources: Vec<ObjectId>,
        #[arg(long)]
        compact: bool,
        /// Verify the sources and preview the replacement size without writing.
        #[arg(long)]
        dry_run: bool,
        /// Match the exact plan ID returned by a previous dry-run.
        #[arg(long, conflicts_with = "dry_run")]
        expect_plan: Option<ObjectId>,
        /// Maximum physical bytes to scan across source packs. Defaults to 512 MiB.
        #[arg(long)]
        source_budget: Option<u64>,
        /// Maximum decoded bytes in the replacement pack. Defaults to 128 MiB.
        #[arg(long)]
        payload_budget: Option<u64>,
    },
    /// Verify the index and every payload; optionally reconstruct a damaged footer in memory.
    Verify {
        pack: PathBuf,
        #[arg(long)]
        recover_index: bool,
    },
    /// Restore exact Blobs to the repository pool; no refs or repository metadata are changed.
    Hydrate {
        pack: PathBuf,
        #[arg(long)]
        recover_index: bool,
    },
    /// Recover only missing Blobs from an exact native revision and its ancestors.
    RecoverRevision {
        #[arg(default_value = "@")]
        source: ravel::selector::Revision,
        #[arg(long = "from-pack", required = true)]
        packs: Vec<PathBuf>,
        #[arg(long)]
        recover_index: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Extract and verify one exact Blob into a new file without changing the pack.
    Extract {
        pack: PathBuf,
        blob: ObjectId,
        #[arg(long)]
        into: PathBuf,
        #[arg(long)]
        recover_index: bool,
    },
}

pub(super) fn run(cli: &crate::Cli, command: &PackCommand) -> io::Result<()> {
    let result = match command {
        PackCommand::Create {
            into,
            blobs,
            compact,
        } => {
            let repo = crate::repository_at(cli)?;
            let encoding = if *compact {
                PackEncoding::Compact
            } else {
                PackEncoding::Raw
            };
            BlobPack::write_encoded(repo.pool(), blobs.clone(), into, encoding)?;
            json!({
                "schema":1,"action":"create","pack":into,
                "records":BlobPack::open(into)?.len(),"loose_objects_retained":true
            })
        }
        PackCommand::FromRevision {
            source,
            into,
            compact,
        } => {
            let repo = crate::repository_at(cli)?;
            let encoding = if *compact {
                PackEncoding::Compact
            } else {
                PackEncoding::Raw
            };
            let (commit, records) =
                BlobPack::write_revision_encoded(&repo, source, into, encoding)?;
            json!({"schema":1,"action":"from_revision","pack":into,"source_commit":commit.to_string(),
                "records":records,"loose_objects_retained":true})
        }
        PackCommand::Attach { pack } => {
            let repo = crate::repository_at(cli)?;
            let attachment = repo.pool().attach_blob_pack(pack)?;
            json!({"schema":1,"action":"attach","attachment":attachment,"loose_objects_retained":true})
        }
        PackCommand::Staging { cleanup } => {
            let repo = crate::repository_at(cli)?;
            let report = repo.pool().inspect_pack_staging(*cleanup)?;
            json!({"schema":1,"action":"pack_staging","staging":report,"registered_objects_touched":false})
        }
        PackCommand::Repack {
            sources,
            compact,
            dry_run,
            expect_plan,
            source_budget,
            payload_budget,
        } => {
            let repo = crate::repository_at(cli)?;
            let encoding = if *compact {
                PackEncoding::Compact
            } else {
                PackEncoding::Raw
            };
            let mut limits = ravel::pool::PackRelayoutLimits::default();
            if let Some(bytes) = *source_budget {
                limits.source_bytes = bytes;
            }
            if let Some(bytes) = *payload_budget {
                limits.payload_bytes = bytes;
            }
            if *dry_run {
                let preview = repo
                    .pool()
                    .preview_repack_blobs_with_limits(sources, encoding, limits)?;
                json!({"schema":1,"action":"repack_preview","preview":preview,"original_copies_retained":true})
            } else {
                let result = repo.pool().repack_blobs_with_limits(
                    sources,
                    encoding,
                    *expect_plan,
                    limits,
                )?;
                json!({"schema":1,"action":"repack","repacking":result,"original_copies_retained":true})
            }
        }
        PackCommand::Verify {
            pack,
            recover_index,
        } => {
            let mut reader = open(pack, *recover_index)?;
            // Reconstructing the index already checked every payload.
            if !recover_index {
                reader.verify_all()?;
            }
            json!({"schema":1,"action":"verify","pack":pack,"records":reader.len(),"recovered_index":recover_index})
        }
        PackCommand::Hydrate {
            pack,
            recover_index,
        } => {
            let repo = crate::repository_at(cli)?;
            let mut reader = open(pack, *recover_index)?;
            let objects = reader.hydrate(repo.pool())?;
            json!({"schema":1,"action":"hydrate","pack":pack,"records":objects,"refs_changed":false})
        }
        PackCommand::RecoverRevision {
            source,
            packs,
            recover_index,
            dry_run,
        } => {
            let repo = crate::repository_at(cli)?;
            let receipt =
                BlobPack::recover_revision(&repo, source, packs, *recover_index, *dry_run)?;
            json!({"schema":1,"action":"recover_revision","recovery":receipt,"refs_changed":false})
        }
        PackCommand::Extract {
            pack,
            blob,
            into,
            recover_index,
        } => {
            let mut reader = open(pack, *recover_index)?;
            let directory = into
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let mut staged = tempfile::NamedTempFile::new_in(directory)?;
            reader.copy_blob(*blob, staged.as_file_mut())?;
            staged.as_file().sync_all()?;
            staged.persist_noclobber(into).map_err(|err| err.error)?;
            #[cfg(unix)]
            std::fs::File::open(directory)?.sync_all()?;
            json!({
                "schema":1,"action":"extract","pack":pack,"blob":blob.to_string(),"into":into,
                "recovered_index":recover_index
            })
        }
    };
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{result}")
    } else {
        match command {
            PackCommand::Create { into, .. } => writeln!(
                out,
                "Created verified Blob pack {}. Loose objects retained.",
                into.display()
            ),
            PackCommand::FromRevision { into, .. } => writeln!(
                out,
                "Created verified Blob history pack {}. Loose objects retained.",
                into.display()
            ),
            PackCommand::Attach { .. } => writeln!(
                out,
                "Attached verified Blob pack {}: {} newly indexed Blobs. Loose objects retained.",
                result["attachment"]["pack"].as_str().unwrap_or("unknown"),
                result["attachment"]["newly_registered"]
            ),
            PackCommand::Staging { cleanup } => {
                let stage = &result["staging"];
                if *cleanup {
                    writeln!(
                        out,
                        "Removed {} abandoned staging files ({} bytes). No named packs touched.",
                        stage["removed_files"], stage["removed_bytes"]
                    )
                } else {
                    writeln!(
                        out,
                        "{} abandoned staging files ({} bytes), {} unrecognized entries. Nothing removed.",
                        stage["staged_files"], stage["staged_bytes"], stage["unrecognized_entries"]
                    )
                }
            }
            PackCommand::Repack { dry_run: true, .. } => {
                let plan = &result["preview"];
                if plan["would_repack"].as_bool() == Some(true) {
                    if let Some(id) = plan["plan_id"].as_str() {
                        writeln!(out, "Exact plan: {id}")?;
                    }
                    writeln!(
                        out,
                        "Verified {} records; at most {} bytes for one replacement file. No routes or packs changed.",
                        plan["records"], plan["replacement_file_upper_bound_bytes"]
                    )
                } else {
                    writeln!(
                        out,
                        "Fewer than two source packs contribute active routes. No changes."
                    )
                }
            }
            PackCommand::Repack { .. } => {
                if let Some(target) = result["repacking"]["target"].as_str() {
                    writeln!(
                        out,
                        "Moved {} Blob routes to verified pack {target}. Prior copies retained.",
                        result["repacking"]["records"]
                    )
                } else {
                    writeln!(
                        out,
                        "The selected packs do not span multiple active routes. Nothing changed."
                    )
                }
            }
            PackCommand::Verify {
                pack,
                recover_index,
            } => writeln!(
                out,
                "Verified Blob pack {}{}.",
                pack.display(),
                if *recover_index {
                    " with an in-memory rebuilt index"
                } else {
                    ""
                }
            ),
            PackCommand::Hydrate { pack, .. } => writeln!(
                out,
                "Hydrated verified Blobs from {}. No refs changed.",
                pack.display()
            ),
            PackCommand::RecoverRevision { .. } => writeln!(
                out,
                "Verified recovery for {}: {} needed Blobs, {} installed. No refs changed.",
                result["recovery"]["commit"].as_str().unwrap_or("unknown"),
                result["recovery"]["needed_blobs"],
                result["recovery"]["installed_blobs"]
            ),
            PackCommand::Extract { blob, into, .. } => {
                writeln!(out, "Verified Blob {blob} into {}.", into.display())
            }
        }
    }
}

fn open(path: &Path, recover: bool) -> io::Result<BlobPack> {
    if recover {
        BlobPack::recover_index(path)
    } else {
        BlobPack::open(path)
    }
}
