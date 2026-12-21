//! A measured representation policy for routine Project backups. The
//! ordinary canonical stream is always emitted first. Family framing is
//! retained only when it beats an actual compatible encoding and a private
//! full equivalence check proves it represents precisely that stream.
use super::{
    commands::{DEFAULT_PLACEMENT_WORK_BYTES, FamilyFrameBudget, parent, publish},
    plan::{Plan, is_placement_exhaustion},
    reader::Reader,
    rebuild::rebuild,
    writer::write_layout,
};
use crate::project_exchange::{
    ArchiveBindings, ProjectArchiveBudget, ProjectExchangeReceipt, Selection, bundle, invalid,
    write_archive_body,
};
use serde::Serialize;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

/// Two maximum Zstd windows: below this range the extra catalog and whole
/// proof passes have not established enough benefit for routine use.
const MIN_TRIAL_NATIVE_BYTES: u64 = 16 << 20;
const FRAME_TARGET: u64 = 4 << 20;
const WIN_PERCENT: u128 = 90;
// A release also promises an independent restore from its wire capsule.
// Charge that seekable reassembly cost by demanding a larger size win.
const RELEASE_WIN_PERCENT: u128 = 80;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectBackupEncoding {
    Raw,
    Compact,
    FamilyFramed,
}

#[derive(Debug, Serialize)]
pub struct AutomaticProjectBackup {
    pub exchange: ProjectExchangeReceipt,
    pub representation: ProjectBackupEncoding,
    pub encoded_bytes: u64,
    pub native_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compact_control_bytes: Option<u64>,
}

pub(in crate::project_exchange) fn write_automatic(
    selection: &Selection,
    bindings: &ArchiveBindings,
    into: &Path,
    admission: ProjectArchiveBudget,
) -> io::Result<AutomaticProjectBackup> {
    if into.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Project backup will not replace an existing file",
        ));
    }
    let area = parent(into);
    let mut raw = tempfile::NamedTempFile::new_in(area)?;
    let objects = admission.objects()?;
    let exchange = write_archive_body(
        selection,
        bindings,
        raw.as_file_mut(),
        admission.payload_bytes,
        objects,
    )?;
    let native_bytes = raw.as_file().metadata()?.len();

    if native_bytes < MIN_TRIAL_NATIVE_BYTES || !temporary_space(area, native_bytes) {
        publish(raw, into)?;
        return Ok(AutomaticProjectBackup {
            exchange,
            native_bytes,
            encoded_bytes: native_bytes,
            representation: ProjectBackupEncoding::Raw,
            compact_control_bytes: None,
        });
    }

    let mut compact = tempfile::NamedTempFile::new_in(area)?;
    raw.as_file_mut().rewind()?;
    let compact_result = (|| {
        let mut encoder = bundle::compact::start(compact.as_file_mut())?;
        let copied = io::copy(raw.as_file_mut(), &mut encoder)?;
        if copied != native_bytes {
            return Err(invalid(
                "canonical backup size changed during compact comparison",
            ));
        }
        encoder.finish()?;
        bundle::compact::check_stored(compact.as_file(), admission.compact_limits(objects)?)
    })();
    if let Err(error) = compact_result {
        if error.kind() != io::ErrorKind::StorageFull {
            return Err(error);
        }
        // Only optional optimization ran out of space. The already
        // checked canonical backup can still be published atomically.
        drop(compact);
        publish(raw, into)?;
        return Ok(AutomaticProjectBackup {
            exchange,
            native_bytes,
            encoded_bytes: native_bytes,
            representation: ProjectBackupEncoding::Raw,
            compact_control_bytes: None,
        });
    }

    let compact_bytes = compact.as_file().metadata()?.len();
    let incumbent = compact_bytes.min(native_bytes);
    if temporary_space(area, incumbent) {
        match family_trial(
            raw.as_file_mut(),
            area,
            admission,
            incumbent,
            native_bytes,
            &exchange,
            WIN_PERCENT,
        ) {
            Ok(Some((frame, encoded_bytes))) => {
                drop(compact);
                drop(raw);
                publish(frame, into)?;
                return Ok(AutomaticProjectBackup {
                    exchange,
                    native_bytes,
                    encoded_bytes,
                    representation: ProjectBackupEncoding::FamilyFramed,
                    compact_control_bytes: Some(compact_bytes),
                });
            }
            Ok(None) => (),
            Err(error)
                if error.kind() == io::ErrorKind::StorageFull
                    || is_placement_exhaustion(&error) => {}
            Err(error) => return Err(error),
        }
    }
    let (representation, encoded_bytes) = if compact_bytes < native_bytes {
        drop(raw);
        publish(compact, into)?;
        (ProjectBackupEncoding::Compact, compact_bytes)
    } else {
        drop(compact);
        publish(raw, into)?;
        (ProjectBackupEncoding::Raw, native_bytes)
    };
    Ok(AutomaticProjectBackup {
        exchange,
        native_bytes,
        encoded_bytes,
        representation,
        compact_control_bytes: Some(compact_bytes),
    })
}

/// A release already has its compact-compatible source in private staging.
/// Try family framing against those actual stored bytes without changing
/// the ordinary compact fallback or doing any extra write for small sources.
pub(crate) fn try_release_family(
    compact: &Path,
    candidate: &Path,
    admission: ProjectArchiveBudget,
    exchange: &ProjectExchangeReceipt,
) -> io::Result<bool> {
    if exchange.object_bytes < MIN_TRIAL_NATIVE_BYTES {
        return Ok(false);
    }
    let area = parent(candidate);
    let input = crate::io::open_regular_nofollow(compact)?;
    let incumbent = input.metadata()?.len();
    let minimum_space = exchange
        .object_bytes
        .saturating_add(incumbent)
        .saturating_add(32 << 20);
    if !temporary_space(area, minimum_space) {
        return Ok(false);
    }
    let attempt = || {
        let mut raw = tempfile::tempfile_in(area)?;
        let objects = admission.objects()?;
        let mut decoder = bundle::compact::Input::open(input, admission.compact_limits(objects)?)?;
        let native_bytes = io::copy(&mut decoder, &mut raw)?;
        raw.rewind()?;
        let framed = family_trial(
            &mut raw,
            area,
            admission,
            incumbent,
            native_bytes,
            exchange,
            RELEASE_WIN_PERCENT,
        )?;
        Ok::<_, io::Error>(framed.map(|(file, _)| file))
    };
    match attempt() {
        Ok(Some(file)) => {
            publish(file, candidate)?;
            Ok(true)
        }
        Ok(None) => Ok(false),
        Err(error)
            if error.kind() == io::ErrorKind::StorageFull || is_placement_exhaustion(&error) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

fn family_trial(
    canonical: &mut File,
    area: &Path,
    archive: ProjectArchiveBudget,
    incumbent: u64,
    native_bytes: u64,
    exchange: &ProjectExchangeReceipt,
    win_percent: u128,
) -> io::Result<Option<(tempfile::NamedTempFile, u64)>> {
    let plan = Plan::read(canonical, archive, DEFAULT_PLACEMENT_WORK_BYTES)?;
    let mut frame = tempfile::NamedTempFile::new_in(area)?;
    let receipt = write_layout(
        canonical,
        frame.as_file_mut(),
        &plan.records,
        &plan.fixed,
        FRAME_TARGET,
    )?;
    if u128::from(receipt.stored_bytes) * 100 > u128::from(incumbent) * win_percent {
        return Ok(None);
    }
    let budget = FamilyFrameBudget {
        archive,
        ..Default::default()
    };
    let (limits, max_native, rows) = budget.limits()?;
    let mut file = frame.reopen()?;
    file.rewind()?;
    let mut reader = Reader::open(file, area, limits)?;
    // This canonical input was written and fully checked by the ordinary
    // Project archive emitter, then held privately. Check every framed
    // byte against it rather than writing a duplicate full native spool.
    let mut compare = CompareCanonical {
        file: canonical,
        compared: 0,
    };
    let checked = rebuild(&mut reader, &mut compare, rows, max_native)?;
    if checked.native_bytes != native_bytes
        || checked.records != exchange.objects
        || compare.compared != native_bytes
        || plan.payload_bytes != exchange.object_bytes
    {
        return Err(invalid(
            "family backup did not reassemble exactly to the trusted canonical input",
        ));
    }
    Ok(Some((frame, receipt.stored_bytes)))
}

fn temporary_space(area: &Path, estimate: u64) -> bool {
    // This is an advisory opportunity to skip the comparison, not the
    // admission/verification invariant. Concurrent allocations can still
    // consume the available capacity, so actual ENOSPC is handled above.
    fs2::available_space(area).is_ok_and(|bytes| bytes >= estimate.saturating_add(2 << 20))
}

struct CompareCanonical<'a> {
    file: &'a mut File,
    compared: u64,
}

impl Write for CompareCanonical<'_> {
    fn write(&mut self, candidate: &[u8]) -> io::Result<usize> {
        let mut known = [0; 16 << 10];
        for group in candidate.chunks(known.len()) {
            self.file.read_exact(&mut known[..group.len()])?;
            if known[..group.len()] != *group {
                return Err(invalid(
                    "reframed record differs from the exact canonical original",
                ));
            }
        }
        self.compared = self
            .compared
            .checked_add(candidate.len() as u64)
            .ok_or_else(|| invalid("canonical archive comparison exceeds its counter"))?;
        Ok(candidate.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for CompareCanonical<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}
