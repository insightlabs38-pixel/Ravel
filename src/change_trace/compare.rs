//! Compare two proposals by patch identity rather than by Tree.
use crate::{object::ObjectId, patch_identity::PatchSignature, repository::Repository};
use serde::Serialize;
use std::{collections::BTreeMap, io};

/// One fragment named in a patch comparison.
#[derive(Debug, Serialize)]
pub struct FragmentSummary {
    pub path: String,
    pub kind: crate::patch_identity::FragmentKind,
    pub removed: usize,
    pub added: usize,
}

#[derive(Debug, Serialize)]
pub struct ProposalPatch {
    pub revision: String,
    pub base: String,
    pub proposed: String,
    pub identity: String,
    pub fragments: usize,
}

/// Whether two proposals make the same change, independent of their bases.
#[derive(Debug, Serialize)]
pub struct PatchComparison {
    pub left: ProposalPatch,
    pub right: ProposalPatch,
    pub same_patch: bool,
    pub base_changed: bool,
    pub kept: usize,
    pub added: Vec<FragmentSummary>,
    pub removed: Vec<FragmentSummary>,
}

impl Repository {
    /// The patch a Change Revision proposes: its base Tree to its proposed Tree.
    pub fn proposal_signature(
        &self,
        base: ObjectId,
        proposed: ObjectId,
    ) -> io::Result<PatchSignature> {
        let before = self.tree_files(Some(base))?;
        let after = self.tree_files(Some(proposed))?;
        let mut signature = self.speculative_signature(&before, &after, &BTreeMap::new())?;
        signature.commit = proposed;
        signature.parent = Some(base);
        Ok(signature)
    }

    /// Compare two exact Change Revisions (of the same or different Changes,
    /// for example an original and its restacked successor) by patch identity.
    pub fn compare_revision_patches(
        &self,
        left: ObjectId,
        right: ObjectId,
    ) -> io::Result<PatchComparison> {
        let l = self.change_revision(left)?;
        let r = self.change_revision(right)?;
        let ls = self.proposal_signature(l.base, l.proposed)?;
        let rs = self.proposal_signature(r.base, r.proposed)?;
        let mut pool: BTreeMap<_, Vec<&crate::patch_identity::Fragment>> = BTreeMap::new();
        for f in &ls.fragments {
            pool.entry(f.key).or_default().push(f);
        }
        let mut added = Vec::new();
        let mut kept = 0;
        for f in &rs.fragments {
            match pool.get_mut(&f.key).and_then(Vec::pop) {
                Some(_) => kept += 1,
                None => added.push(summary(f)),
            }
        }
        let removed = pool.values().flatten().map(|f| summary(f)).collect();
        let proposal = |rev: &crate::changes::ChangeRevision, s: &PatchSignature| ProposalPatch {
            revision: rev.id.to_string(),
            base: rev.base.to_string(),
            proposed: rev.proposed.to_string(),
            identity: s.identity.to_string(),
            fragments: s.fragments.len(),
        };
        Ok(PatchComparison {
            same_patch: ls.identity == rs.identity,
            base_changed: l.base != r.base,
            left: proposal(&l, &ls),
            right: proposal(&r, &rs),
            kept,
            added,
            removed,
        })
    }
}

fn summary(f: &crate::patch_identity::Fragment) -> FragmentSummary {
    FragmentSummary {
        path: f.path.clone(),
        kind: f.kind,
        removed: f.removed,
        added: f.added,
    }
}
