//! Dirent resolution and directory tree construction.

use std::collections::{HashMap, HashSet};

use log::warn;

use crate::node::Dirent;
use crate::scan::NodeIndex;

/// Kind of filesystem entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// Directory.
    Directory,
    /// Regular file.
    File,
    /// Symbolic link.
    Symlink,
    /// Character device.
    CharDevice,
    /// Block device.
    BlockDevice,
    /// FIFO.
    Fifo,
    /// Socket.
    Socket,
    /// Unrecognised inode type.
    Unknown,
}

impl EntryKind {
    /// Classify an inode mode.
    #[must_use]
    pub const fn from_mode(mode: u32) -> Self {
        match mode & 0o170_000 {
            0o040_000 => Self::Directory,
            0o100_000 => Self::File,
            0o120_000 => Self::Symlink,
            0o020_000 => Self::CharDevice,
            0o060_000 => Self::BlockDevice,
            0o010_000 => Self::Fifo,
            0o140_000 => Self::Socket,
            _ => Self::Unknown,
        }
    }
}

/// A resolved filesystem entry.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Path components, relative to the extraction root.
    pub path: Vec<Vec<u8>>,
    /// The dirent that produced this entry.
    pub dirent: Dirent,
    /// Inode number.
    pub ino: u32,
    /// Entry kind.
    pub kind: EntryKind,
}

/// Statistics about tree construction.
#[derive(Debug, Default, Clone)]
pub struct TreeStats {
    /// Entries reachable from the root.
    pub entries: usize,
    /// Dirents whose parent is not reachable from the root.
    pub orphans: usize,
    /// Dirents whose target inode is missing.
    pub missing_inodes: usize,
    /// Directory cycles detected.
    pub cycles: usize,
    /// Total warnings.
    pub warnings: usize,
}

/// A reconstructed filesystem tree.
#[derive(Debug)]
pub struct Tree {
    /// Entries in pre-order (parents before children).
    pub entries: Vec<Entry>,
    /// Tree statistics.
    pub stats: TreeStats,
}

#[derive(Hash, PartialEq, Eq)]
struct DirKey {
    pino: u32,
    name: Vec<u8>,
}

/// Build a filesystem tree from scanned nodes.
///
/// Dirents are resolved by `(parent inode, name)` and newest version wins.
/// Entries with `ino == 0` are deletions and are discarded.
#[must_use]
pub fn build_tree(index: &NodeIndex) -> Tree {
    let mut resolved: HashMap<DirKey, Dirent> = HashMap::new();
    for dirent in &index.dirents {
        let key = DirKey {
            pino: dirent.pino,
            name: dirent.name.clone(),
        };
        match resolved.get(&key) {
            Some(existing) if existing.version >= dirent.version => {}
            _ => {
                resolved.insert(key, dirent.clone());
            }
        }
    }
    resolved.retain(|_, dirent| dirent.ino != 0);

    let mut children: HashMap<u32, Vec<Dirent>> = HashMap::new();
    for dirent in resolved.values() {
        children
            .entry(dirent.pino)
            .or_default()
            .push(dirent.clone());
    }
    for dirents in children.values_mut() {
        dirents.sort_by(|a, b| a.name.cmp(&b.name));
    }

    let mut tree = Tree {
        entries: Vec::new(),
        stats: TreeStats::default(),
    };
    let mut path = Vec::new();
    let mut ancestors = HashSet::new();
    let mut visited_dirs = HashSet::new();
    visited_dirs.insert(1u32);

    walk(
        1,
        &mut path,
        &children,
        index,
        &mut tree,
        &mut ancestors,
        &mut visited_dirs,
        0,
    );

    tree.stats.orphans = resolved
        .values()
        .filter(|dirent| !visited_dirs.contains(&dirent.pino))
        .count();
    if tree.stats.orphans > 0 {
        tree.stats.warnings += 1;
        warn!(
            "{} dirent(s) are not reachable from the root inode",
            tree.stats.orphans
        );
    }

    tree
}

#[allow(clippy::too_many_arguments)]
fn walk(
    pino: u32,
    path: &mut Vec<Vec<u8>>,
    children: &HashMap<u32, Vec<Dirent>>,
    index: &NodeIndex,
    tree: &mut Tree,
    ancestors: &mut HashSet<u32>,
    visited_dirs: &mut HashSet<u32>,
    depth: usize,
) {
    if depth > 256 {
        tree.stats.warnings += 1;
        warn!("directory depth limit reached at inode {pino}");
        return;
    }

    let Some(dirents) = children.get(&pino) else {
        return;
    };

    for dirent in dirents {
        if dirent.ino == 0 {
            continue;
        }

        let Some(inode) = index.latest_inode(dirent.ino) else {
            tree.stats.missing_inodes += 1;
            tree.stats.warnings += 1;
            warn!(
                "dirent {:?} references missing inode {}",
                String::from_utf8_lossy(&dirent.name),
                dirent.ino
            );
            continue;
        };

        let kind = EntryKind::from_mode(inode.mode);
        path.push(dirent.name.clone());
        tree.entries.push(Entry {
            path: path.clone(),
            dirent: dirent.clone(),
            ino: dirent.ino,
            kind,
        });
        tree.stats.entries += 1;

        if kind == EntryKind::Directory {
            if ancestors.insert(dirent.ino) {
                if visited_dirs.insert(dirent.ino) {
                    walk(
                        dirent.ino,
                        path,
                        children,
                        index,
                        tree,
                        ancestors,
                        visited_dirs,
                        depth + 1,
                    );
                } else {
                    // Hard-linked directories are not valid on Unix. Refusing
                    // to descend into one more than once also prevents a
                    // crafted image from causing exponential path expansion.
                    tree.stats.warnings += 1;
                    warn!(
                        "directory inode {} is reachable through more than one path; \
                         not descending again ({:?})",
                        dirent.ino,
                        String::from_utf8_lossy(&dirent.name)
                    );
                }
                ancestors.remove(&dirent.ino);
            } else {
                tree.stats.cycles += 1;
                tree.stats.warnings += 1;
                warn!(
                    "directory cycle detected at inode {} ({:?})",
                    dirent.ino,
                    String::from_utf8_lossy(&dirent.name)
                );
            }
        }

        path.pop();
    }
}
