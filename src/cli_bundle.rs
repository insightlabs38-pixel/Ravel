use clap::Subcommand;
use ravel::selector::Revision;
use serde_json::json;
use std::{
    io::{self, Write},
    path::PathBuf,
};
#[derive(Subcommand)]
pub(super) enum BundleCommand {
    /// Export one exact native commit and its complete reachable history.
    Write {
        #[arg(default_value = "@")]
        revision: Revision,
        #[arg(long)]
        into: PathBuf,
        #[arg(long)]
        base: Option<Revision>,
        /// Wrap the verified native bundle in one bounded compressed frame.
        #[arg(long)]
        compact: bool,
    },
    /// Receive verified objects on a new inactive branch.
    Receive {
        input: PathBuf,
        #[arg(long)]
        branch: ravel::refs::BranchName,
        #[arg(long)]
        expect_base: Option<ravel::object::ObjectId>,
    },
    /// Deep-check a full backup by restoring it in disposable scratch.
    Verify {
        input: PathBuf,
        #[arg(long)]
        scratch: Option<PathBuf>,
        /// Full backup at the root of an incremental chain.
        #[arg(long)]
        base: Option<PathBuf>,
        /// Later increments in the exact order they will be restored.
        #[arg(long, requires = "base")]
        then: Vec<PathBuf>,
    },
    /// Write the exact named branches and tags to an independent recovery archive.
    WriteRefs {
        #[arg(long)]
        into: PathBuf,
        /// Reuse the bounded compressed frame for the named-ref archive.
        #[arg(long)]
        compact: bool,
        /// Include only these exact branches rather than the complete ref set.
        #[arg(long = "branch")]
        branches: Vec<ravel::refs::BranchName>,
        /// Also retain this exact tag in a selected archive.
        #[arg(long = "tag", requires = "branches")]
        tags: Vec<ravel::tags::TagName>,
        /// Default branch in the partial archive when the original is omitted.
        #[arg(long, requires = "branches")]
        archive_default: Option<ravel::refs::BranchName>,
        /// Active branch in the partial archive when the original is omitted.
        #[arg(long, requires = "branches")]
        archive_active: Option<ravel::refs::BranchName>,
        /// Independently admit this many decoded object bytes (default 2 GiB).
        #[arg(long)]
        byte_budget: Option<u64>,
        /// Independently admit this many named refs (default 8,192).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=131_072))]
        ref_budget: Option<u32>,
        /// Independently admit this many typed objects (default one million).
        #[arg(long)]
        object_budget: Option<usize>,
    },
    /// Inspect declared named refs, roles and counts without verifying the payload.
    InspectRefs {
        input: PathBuf,
        /// Inspect wider declared ref sets than the default 8,192.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=131_072))]
        ref_budget: Option<u32>,
    },
    /// Check a full named-ref archive's bytes and graph without materializing a repository.
    CheckRefs {
        input: PathBuf,
        /// Bound decoded record bytes (default 2 GiB).
        #[arg(long)]
        byte_budget: Option<u64>,
        /// Bound canonical ref rows (default 8,192).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=131_072))]
        ref_budget: Option<u32>,
        /// Bound available typed records and graph work.
        #[arg(long)]
        object_budget: Option<usize>,
        /// Bound retained record metadata, excluding the header and typed index.
        #[arg(long)]
        metadata_budget: Option<u64>,
    },
    /// Restore an archive's repository identity, branch names and tags.
    RestoreRefs {
        input: PathBuf,
        #[arg(long)]
        into: PathBuf,
        /// Keep the exact restored branch and tag histories in a verified Blob pack.
        #[arg(long)]
        packed: bool,
        /// Materialize the archived active branch into the new editable repository.
        #[arg(long)]
        checkout: bool,
        /// Preserve checked relative symbolic links in this fresh checkout.
        #[arg(long, requires = "checkout")]
        checkout_safe_links: bool,
        /// Independently admit this many decoded object bytes (default 2 GiB).
        #[arg(long)]
        byte_budget: Option<u64>,
        /// Independently admit this many named refs (default 8,192).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=131_072))]
        ref_budget: Option<u32>,
        /// Independently admit this many typed objects (default one million).
        #[arg(long)]
        object_budget: Option<usize>,
    },
    /// Rehearse restoring every archived native ref in disposable scratch.
    VerifyRefs {
        input: PathBuf,
        /// Verify through an independently restored packed pool in scratch.
        #[arg(long)]
        packed: bool,
        #[arg(long)]
        scratch: Option<PathBuf>,
        /// Independently admit this many decoded object bytes (default 2 GiB).
        #[arg(long)]
        byte_budget: Option<u64>,
        /// Independently admit this many named refs (default 8,192).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=131_072))]
        ref_budget: Option<u32>,
        /// Independently admit this many typed objects (default one million).
        #[arg(long)]
        object_budget: Option<usize>,
    },
    /// Restore a native bundle into a fresh repository.
    Restore {
        input: PathBuf,
        #[arg(long)]
        into: PathBuf,
        /// Publish a fresh verified repository with packed-only restored Blob records.
        #[arg(long)]
        packed: bool,
    },
}
fn archive_budget(
    bytes: Option<u64>,
    refs: Option<u32>,
    objects: Option<usize>,
) -> ravel::repository_archive::RepositoryArchiveBudget {
    ravel::repository_archive::RepositoryArchiveBudget {
        payload_bytes: bytes,
        refs: refs.map(|n| n as usize),
        objects,
    }
}

pub(super) fn run(cli: &crate::Cli, command: &BundleCommand) -> io::Result<()> {
    if let BundleCommand::InspectRefs { input, ref_budget } = command {
        let proof = ravel::repository_archive::inspect_refs(input, ref_budget.map(|n| n as usize))?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"repository_archive_inspection":proof})
            )
        } else {
            writeln!(
                out,
                "{}: {} declared refs, {} declared objects, {} archive bytes. Payload not verified.",
                proof.repository,
                proof.refs.len(),
                proof.declared_objects,
                proof.encoded_archive_bytes
            )?;
            writeln!(
                out,
                "Default: {}; active: {}.",
                proof.default_branch, proof.active_branch
            )
        };
    }
    if let BundleCommand::CheckRefs {
        input,
        byte_budget,
        ref_budget,
        object_budget,
        metadata_budget,
    } = command
    {
        let proof = ravel::repository_archive::check_refs_streamed(
            input,
            archive_budget(*byte_budget, *ref_budget, *object_budget),
            *metadata_budget,
        )?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"repository_archive_stream_check":proof})
            )
        } else {
            writeln!(
                out,
                "{}: streamed {} verified objects across {} named refs. No restore rehearsed.",
                proof.archive.repository,
                proof.archive.objects,
                proof.archive.refs.len()
            )
        };
    }
    if let BundleCommand::Restore {
        input,
        into,
        packed: true,
    } = command
    {
        let receipt = ravel::bundle::restore_packed(input, into)?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({
                    "schema":1, "bundle":receipt.bundle, "pack":receipt.pack,
                    "minimum_repository_schema":receipt.minimum_repository_schema,
                })
            )
        } else {
            writeln!(
                out,
                "{}: restored {} objects with {} Blob records in a verified pack.",
                receipt.bundle.commit, receipt.bundle.objects, receipt.pack.entries
            )
        };
    }
    if let BundleCommand::RestoreRefs {
        input,
        into,
        packed,
        checkout: true,
        checkout_safe_links,
        byte_budget,
        ref_budget,
        object_budget,
    } = command
    {
        let receipt = ravel::repository_archive::restore_refs_checkout_with_link_policy(
            input,
            into,
            *packed,
            archive_budget(*byte_budget, *ref_budget, *object_budget),
            *checkout_safe_links,
        )?;
        let mut out = io::stdout().lock();
        return if cli.json {
            let mut result = serde_json::to_value(&receipt).map_err(io::Error::other)?;
            result["schema"] = json!(1);
            writeln!(out, "{result}")
        } else {
            writeln!(
                out,
                "Repository {}: restored {} {}named refs and {} files{} from {}.",
                receipt.archive.repository,
                receipt.archive.refs.len(),
                if receipt.archive.selected_refs_only {
                    "selected "
                } else {
                    ""
                },
                receipt.checkout.files,
                receipt
                    .checked_links
                    .map_or_else(String::new, |n| format!(" and {n} checked links")),
                receipt.archive.active_branch
            )
        };
    }
    if let BundleCommand::RestoreRefs {
        input,
        into,
        packed: true,
        checkout: false,
        checkout_safe_links: _,
        byte_budget,
        ref_budget,
        object_budget,
    } = command
    {
        let receipt = ravel::repository_archive::restore_refs_packed_with_admission(
            input,
            into,
            archive_budget(*byte_budget, *ref_budget, *object_budget),
        )?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(out, "{}", {
                let mut result = serde_json::to_value(&receipt).map_err(io::Error::other)?;
                result["schema"] = json!(1);
                result
            })
        } else {
            writeln!(
                out,
                "Repository {}: restored {} {}named refs with {} checked packed Blobs.",
                receipt.archive.repository,
                receipt.archive.refs.len(),
                if receipt.archive.selected_refs_only {
                    "selected "
                } else {
                    ""
                },
                receipt.pack.entries
                    + receipt
                        .additional_packs
                        .iter()
                        .map(|pack| pack.entries)
                        .sum::<usize>()
            )
        };
    }
    if let Some((receipt, verified)) = match command {
        BundleCommand::WriteRefs {
            into,
            compact,
            branches,
            tags,
            archive_default,
            archive_active,
            byte_budget,
            ref_budget,
            object_budget,
        } => {
            let selection =
                (!branches.is_empty()).then(|| ravel::repository_archive::ArchiveRefSelection {
                    branches,
                    tags,
                    default: archive_default.as_ref(),
                    active: archive_active.as_ref(),
                });
            Some((
                crate::repository_at(cli)?.archive_refs_with_admission(
                    into,
                    *compact,
                    selection,
                    archive_budget(*byte_budget, *ref_budget, *object_budget),
                )?,
                false,
            ))
        }
        BundleCommand::RestoreRefs {
            input,
            into,
            byte_budget,
            ref_budget,
            object_budget,
            ..
        } => Some((
            ravel::repository_archive::restore_refs_with_admission(
                input,
                into,
                archive_budget(*byte_budget, *ref_budget, *object_budget),
            )?,
            false,
        )),
        BundleCommand::VerifyRefs {
            input,
            packed,
            scratch,
            byte_budget,
            ref_budget,
            object_budget,
        } => {
            let budget = archive_budget(*byte_budget, *ref_budget, *object_budget);
            let receipt = if *packed {
                ravel::repository_archive::verify_packed_refs_with_admission(
                    input,
                    scratch.as_deref(),
                    budget,
                )?
            } else {
                ravel::repository_archive::verify_refs_with_admission(
                    input,
                    scratch.as_deref(),
                    budget,
                )?
            };
            Some((receipt, true))
        }
        _ => None,
    } {
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"archive":receipt,"verified_in_scratch":verified})
            )
        } else {
            writeln!(
                out,
                "Repository {}: {} {}named refs, {} verified objects{}.",
                receipt.repository,
                receipt.refs.len(),
                if receipt.selected_refs_only {
                    "selected "
                } else {
                    ""
                },
                receipt.objects,
                if verified {
                    " checked in disposable scratch"
                } else {
                    ""
                }
            )
        };
    }
    if let BundleCommand::Verify {
        input,
        scratch,
        base: Some(base),
        then,
    } = command
    {
        let inputs: Vec<_> = std::iter::once(input)
            .chain(then)
            .map(PathBuf::as_path)
            .collect();
        let chain =
            ravel::backup_verify::verify_repository_chain(base, &inputs, scratch.as_deref())?;
        let mut out = io::stdout().lock();
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"chain":chain,"verified_in_scratch":true})
            )
        } else {
            let head = chain.increments.last().expect("nonempty verified chain");
            writeln!(
                out,
                "Verified base {} and {} increments through {} in disposable scratch.",
                chain.base.commit,
                chain.increments.len(),
                head.commit
            )
        };
    }
    let receipt = match command {
        BundleCommand::Write {
            revision,
            into,
            base,
            compact,
        } => {
            let repo = crate::repository_at(cli)?;
            if *compact {
                repo.write_compact_bundle_from(revision, base.as_ref(), into)?
            } else {
                repo.write_bundle_from(revision, base.as_ref(), into)?
            }
        }
        BundleCommand::Receive {
            input,
            branch,
            expect_base,
        } => crate::repository_at(cli)?.receive_bundle(input, branch, *expect_base)?,
        BundleCommand::WriteRefs { .. }
        | BundleCommand::RestoreRefs { .. }
        | BundleCommand::InspectRefs { .. }
        | BundleCommand::CheckRefs { .. }
        | BundleCommand::VerifyRefs { .. } => unreachable!(),
        BundleCommand::Restore { input, into, .. } => ravel::bundle::restore(input, into)?,
        BundleCommand::Verify { input, scratch, .. } => {
            ravel::backup_verify::verify_repository_archive(input, scratch.as_deref())?
        }
    };
    let mut out = io::stdout().lock();
    if matches!(command, BundleCommand::Verify { .. }) {
        return if cli.json {
            writeln!(
                out,
                "{}",
                json!({"schema":1,"bundle":receipt,"verified_in_scratch":true})
            )
        } else {
            writeln!(
                out,
                "Verified full bundle {} in disposable scratch ({} objects).",
                receipt.commit, receipt.objects
            )
        };
    }
    if cli.json {
        writeln!(out, "{}", json!({"schema":1,"bundle":receipt}))
    } else {
        writeln!(
            out,
            "{}: {} objects, {} payload bytes",
            receipt.commit, receipt.objects, receipt.payload_bytes
        )
    }
}
