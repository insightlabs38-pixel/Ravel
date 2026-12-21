//! Expand literal directory outputs without keeping one open file per entry.
use super::{
    ARTIFACT_MANIFEST_BYTES, ArtifactEntry, artifact_output_location, charge_manifest_entry,
    invalid,
};
use crate::{
    path::{RepoPath, portable_spelling},
    pool::LoosePool,
};
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::{
    fs::{Dir, File, Metadata, OpenOptions},
    time::SystemTime,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

// Work bound for visiting empty directories and names that do not enter the
// manifest. Kept separate from both file metadata and logical output bytes.
const SCANNED_NAME_BYTES: usize = 16 << 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    modified: SystemTime,
    readonly: bool,
    #[cfg(unix)]
    mode: u32,
}

impl Stamp {
    fn file(meta: &Metadata, device: u64) -> io::Result<Self> {
        if !meta.is_file() || meta.dev() != device {
            return Err(invalid(
                "captured output must be an ordinary file on the task volume",
            ));
        }
        #[cfg(unix)]
        use cap_std::fs::PermissionsExt as _;
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.len(),
            modified: meta.modified()?,
            readonly: meta.permissions().readonly(),
            #[cfg(unix)]
            mode: meta.permissions().mode(),
        })
    }
}

pub(super) struct Plan {
    device: u64,
    files: BTreeMap<String, Stamp>,
}

impl Plan {
    pub(super) fn inspect(base: &Dir, outputs: &[String], bytes: u64) -> io::Result<Self> {
        let device = base.dir_metadata()?.dev();
        let mut plan = Self {
            device,
            files: BTreeMap::new(),
        };
        let mut body_budget = bytes;
        let mut manifest_budget = ARTIFACT_MANIFEST_BYTES - 128;
        let mut discovery = SCANNED_NAME_BYTES;
        for declaration in outputs {
            if let Some(root) = declaration.strip_suffix('/') {
                let before = plan.files.len();
                plan.walk(
                    base,
                    root,
                    |plan, path, stamp| {
                        plan.admit(path, stamp, &mut body_budget, &mut manifest_budget)
                    },
                    &mut discovery,
                )?;
                if before == plan.files.len() {
                    return Err(invalid("declared output tree contains no regular files"));
                }
            } else {
                let (parent, leaf) = artifact_output_location(base, declaration)?;
                let meta = parent.symlink_metadata(leaf)?;
                plan.admit(
                    declaration.clone(),
                    Stamp::file(&meta, device)?,
                    &mut body_budget,
                    &mut manifest_budget,
                )?;
            }
        }
        Ok(plan)
    }

    fn walk(
        &mut self,
        base: &Dir,
        root: &str,
        mut observed: impl FnMut(&mut Self, String, Stamp) -> io::Result<()>,
        discovery: &mut usize,
    ) -> io::Result<()> {
        let mut dirs = vec![root.to_owned()];
        while let Some(path) = dirs.pop() {
            let (parent, leaf) = artifact_output_location(base, &path)?;
            let directory = crate::restore::open_directory(parent, leaf)?;
            if directory.dir_metadata()?.dev() != self.device {
                return Err(invalid(
                    "declared output tree crosses a filesystem boundary",
                ));
            }
            let mut names = BTreeSet::new();
            for entry in directory.entries()? {
                let entry = entry?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| invalid("declared output has a non-portable name"))?;
                let child = format!("{path}/{name}");
                child.parse::<RepoPath>().map_err(io::Error::other)?;
                *discovery = discovery
                    .checked_sub(child.len() + 1)
                    .ok_or_else(|| invalid("declared output tree exceeded its discovery budget"))?;
                if !names.insert(portable_spelling(&name)) {
                    return Err(invalid("declared output tree has aliased entry names"));
                }
                let meta = directory.symlink_metadata(&name)?;
                if meta.is_dir() {
                    dirs.push(child);
                } else {
                    observed(self, child, Stamp::file(&meta, self.device)?)?;
                }
            }
        }
        Ok(())
    }

    fn admit(
        &mut self,
        path: String,
        stamp: Stamp,
        body: &mut u64,
        manifest: &mut usize,
    ) -> io::Result<()> {
        *body = body
            .checked_sub(stamp.size)
            .ok_or_else(|| invalid("artifact outputs exceed this Run's total byte budget"))?;
        charge_manifest_entry(manifest, &path)?;
        if self.files.insert(path, stamp).is_some() {
            return Err(invalid("declared output tree repeats a file"));
        }
        Ok(())
    }

    fn open(&self, base: &Dir, path: &str, stamp: Stamp) -> io::Result<File> {
        let (parent, leaf) = artifact_output_location(base, path)?;
        if Stamp::file(&parent.symlink_metadata(leaf)?, self.device)? != stamp {
            return Err(invalid("declared output changed after tree admission"));
        }
        let out = parent.open_with(
            leaf,
            OpenOptions::new().read(true).follow(FollowSymlinks::No),
        )?;
        if Stamp::file(&out.metadata()?, self.device)? != stamp {
            return Err(invalid("declared output changed while opening"));
        }
        Ok(out)
    }

    pub(super) fn capture(
        self,
        base: &Dir,
        pool: &LoosePool,
        declarations: &[String],
        byte_budget: u64,
    ) -> io::Result<Vec<ArtifactEntry>> {
        let mut result = Vec::with_capacity(self.files.len());
        for (path, &stamp) in &self.files {
            let mut file = self.open(base, path, stamp)?.into_std();
            let before = file.metadata()?;
            let mode = crate::index::mode(&before);
            let blob = pool.put_blob(&mut file, stamp.size)?;
            let after = file.metadata()?;
            let current = self.open(base, path, stamp)?.into_std();
            if after.len() != stamp.size
                || after.modified()? != before.modified()?
                || crate::index::mode(&after) != mode
                || crate::index::mode(&current.metadata()?) != mode
            {
                return Err(invalid("declared output changed during tree capture"));
            }
            result.push(ArtifactEntry {
                path: path.clone(),
                bytes: stamp.size,
                mode: mode as u8,
                blob: blob.to_string(),
            });
        }
        if Self::inspect(base, declarations, byte_budget)?.files != self.files {
            return Err(invalid(
                "declared output tree changed before manifest publication",
            ));
        }
        Ok(result)
    }
}
