//! Keep the public map view, but require lexical validation for every insertion.
use std::collections::BTreeMap;
use std::ops::Deref;

use anyhow::Result;
use camino::{Utf8Path, Utf8PathBuf};

/// Relative components only. This proves neither existence nor symlink safety.
#[derive(Clone, Debug)]
pub(super) struct SubmissionPath(Utf8PathBuf);

impl TryFrom<Utf8PathBuf> for SubmissionPath {
    type Error = anyhow::Error;

    fn try_from(path: Utf8PathBuf) -> Result<Self> {
        super::validate(&path)?;
        Ok(Self(path))
    }
}

impl SubmissionPath {
    pub(super) fn path(&self) -> &Utf8Path {
        &self.0
    }
}

/// No mutable map access: callers can look up raw paths but cannot add them.
#[derive(Debug)]
pub(super) struct PathMap<T>(BTreeMap<Utf8PathBuf, T>);

impl<T> PathMap<T> {
    pub(super) fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub(super) fn insert(&mut self, path: SubmissionPath, value: T) {
        self.0.insert(path.0, value);
    }

    pub(super) fn remove(&mut self, path: &SubmissionPath) {
        self.0.remove(path.path());
    }
}

impl<T> Deref for PathMap<T> {
    type Target = BTreeMap<Utf8PathBuf, T>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
