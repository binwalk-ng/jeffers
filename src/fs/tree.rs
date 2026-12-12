//! Dirent resolution and directory tree construction.

use std::collections::{HashMap, HashSet};

use log::warn;

use crate::node::Dirent;
use crate::scan::NodeIndex;

const MAX_ORPHAN_CHAIN: usize = 100;
const MAX_DEPTH: usize = 256;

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
pub struct Entry<'a> {
    /// Path components, relative to the extraction root.
    pub path: Vec<&'a [u8]>,
    /// The dirent that produced this entry.
    pub dirent: &'a Dirent<'a>,
    /// Inode number.
    pub ino: u32,
    /// Entry kind.
    pub kind: EntryKind,
}

/// Statistics about tree construction.
#[derive(Debug, Default, Clone)]
pub struct TreeStats {
    /// Entries extracted from the root tree or resolved as orphans.
    pub entries: usize,
    /// Dirents resolved outside the root tree (extracted at relative paths).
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
pub struct Tree<'a> {
    /// Entries in pre-order (parents before children).
    pub entries: Vec<Entry<'a>>,
    /// Tree statistics.
    pub stats: TreeStats,
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct DirKey<'a> {
    pino: u32,
    name: &'a [u8],
}

struct Walk<'a, 'c> {
    children: &'c HashMap<u32, Vec<&'a Dirent<'a>>>,
    index: &'a NodeIndex<'a>,
    ancestors: HashSet<u32>,
    visited_dirs: HashSet<u32>,
}

/// Build a filesystem tree from scanned nodes.
///
/// Dirents are resolved by `(parent inode, name)` and newest version wins.
/// The newest dirent for a target inode also wins, so a rename does not leave
/// its old name behind. Entries with `ino == 0` are deletions and are discarded.
/// Dirents outside the root tree are emitted at their longest known relative
/// path.
#[must_use]
pub fn build_tree<'a>(index: &'a NodeIndex<'a>) -> Tree<'a> {
    let resolved = resolve_dirents(index);
    let mut by_ino: HashMap<u32, &Dirent<'a>> = HashMap::new();
    for dirent in resolved.values() {
        by_ino.insert(dirent.ino, *dirent);
    }
    let children = build_children(&resolved);

    let mut tree = Tree {
        entries: Vec::new(),
        stats: TreeStats::default(),
    };
    let mut path = Vec::new();
    let mut walker = Walk {
        children: &children,
        index,
        ancestors: HashSet::new(),
        visited_dirs: HashSet::from([1u32]),
    };

    walker.walk(&mut tree, 1, &mut path, 0);

    // Dirents whose parent chain never reaches the root are still extracted,
    // using the longest chain of known parent names. This is Jefferson's
    // relative-path fallback and avoids losing data from partial images.
    let mut orphans: Vec<&Dirent<'a>> = resolved
        .values()
        .copied()
        .filter(|dirent| !walker.visited_dirs.contains(&dirent.pino))
        .collect();
    orphans.sort_by_key(|dirent| (dirent.offset, dirent.ino));

    let mut seen_paths: HashSet<Vec<&[u8]>> = tree
        .entries
        .iter()
        .map(|entry| entry.path.clone())
        .collect();

    tree.stats.orphans = orphans.len();
    for dirent in orphans {
        let Some(inode) = index.latest_inode(dirent.ino) else {
            tree.stats.missing_inodes += 1;
            tree.stats.warnings += 1;
            warn!(
                "dirent {:?} references missing inode {}",
                String::from_utf8_lossy(dirent.name),
                dirent.ino
            );
            continue;
        };

        let orphan = orphan_path(dirent, &by_ino);
        if !seen_paths.insert(orphan.clone()) {
            tree.stats.warnings += 1;
            warn!(
                "dirent {:?} resolves to a path already present in the tree; \
                 skipping the duplicate",
                String::from_utf8_lossy(dirent.name)
            );
            continue;
        }

        tree.entries.push(Entry {
            path: orphan,
            dirent,
            ino: dirent.ino,
            kind: EntryKind::from_mode(inode.mode),
        });
        tree.stats.entries += 1;
    }

    if tree.stats.orphans > 0 {
        tree.stats.warnings += 1;
        warn!(
            "{} dirent(s) were resolved outside the root inode",
            tree.stats.orphans
        );
    }

    tree
}

/// Keep the newest dirent for each `(parent, name)` pair and each target inode.
///
/// The per-inode rule mirrors Jefferson's dirent dictionary and prevents a
/// rename from leaving the old name behind as a stale extra file. Ties keep
/// the dirent found first in image order, like Jefferson's strict `>` check.
fn resolve_dirents<'a>(index: &'a NodeIndex<'a>) -> HashMap<DirKey<'a>, &'a Dirent<'a>> {
    let mut resolved: HashMap<DirKey<'a>, &'a Dirent<'a>> = HashMap::new();
    let mut latest_by_ino: HashMap<u32, (u32, DirKey<'a>)> = HashMap::new();

    for dirent in &index.dirents {
        let key = DirKey {
            pino: dirent.pino,
            name: dirent.name,
        };

        if resolved
            .get(&key)
            .is_none_or(|existing| dirent.version > existing.version)
        {
            resolved.insert(key.clone(), dirent);
        }

        if dirent.ino != 0
            && latest_by_ino
                .get(&dirent.ino)
                .is_none_or(|(version, _)| dirent.version > *version)
        {
            latest_by_ino.insert(dirent.ino, (dirent.version, key));
        }
    }

    // Deleted names (ino == 0) are discarded, as are names superseded by a
    // newer dirent for the same inode.
    resolved.retain(|key, dirent| {
        dirent.ino != 0
            && latest_by_ino
                .get(&dirent.ino)
                .is_some_and(|(version, winner)| *version == dirent.version && winner == key)
    });
    resolved
}

fn build_children<'a>(
    resolved: &HashMap<DirKey<'a>, &'a Dirent<'a>>,
) -> HashMap<u32, Vec<&'a Dirent<'a>>> {
    let mut children: HashMap<u32, Vec<&'a Dirent<'a>>> = HashMap::new();
    for dirent in resolved.values() {
        children.entry(dirent.pino).or_default().push(*dirent);
    }
    for dirents in children.values_mut() {
        dirents.sort_by(|a, b| a.name.cmp(b.name));
    }
    children
}

/// Build an orphan's path from the longest chain of known parent names.
fn orphan_path<'a>(dirent: &Dirent<'a>, by_ino: &HashMap<u32, &Dirent<'a>>) -> Vec<&'a [u8]> {
    let mut components = vec![dirent.name];
    let mut pino = dirent.pino;
    let mut seen = HashSet::from([dirent.ino]);

    for _ in 0..MAX_ORPHAN_CHAIN {
        if !seen.insert(pino) {
            break;
        }
        let Some(parent) = by_ino.get(&pino) else {
            break;
        };
        components.push(parent.name);
        pino = parent.pino;
    }

    components.reverse();
    components
}

impl<'a> Walk<'a, '_> {
    fn walk(&mut self, tree: &mut Tree<'a>, pino: u32, path: &mut Vec<&'a [u8]>, depth: usize) {
        if depth > MAX_DEPTH {
            // Leave this directory unvisited so its children fall back to
            // orphan resolution instead of being dropped with the subtree.
            self.visited_dirs.remove(&pino);
            tree.stats.warnings += 1;
            warn!("directory depth limit reached at inode {pino}");
            return;
        }

        let dirents: Vec<&Dirent<'a>> = self.children.get(&pino).cloned().unwrap_or_default();
        for dirent in dirents {
            if dirent.ino == 0 {
                continue;
            }

            let Some(inode) = self.index.latest_inode(dirent.ino) else {
                tree.stats.missing_inodes += 1;
                tree.stats.warnings += 1;
                warn!(
                    "dirent {:?} references missing inode {}",
                    String::from_utf8_lossy(dirent.name),
                    dirent.ino
                );
                continue;
            };

            let kind = EntryKind::from_mode(inode.mode);
            path.push(dirent.name);
            tree.entries.push(Entry {
                path: path.clone(),
                dirent,
                ino: dirent.ino,
                kind,
            });
            tree.stats.entries += 1;

            if kind == EntryKind::Directory {
                if self.ancestors.insert(dirent.ino) {
                    if self.visited_dirs.insert(dirent.ino) {
                        self.walk(tree, dirent.ino, path, depth + 1);
                    } else {
                        // Hard-linked directories are not valid on Unix. Refusing
                        // to descend into one more than once also prevents a
                        // crafted image from causing exponential path expansion.
                        tree.stats.warnings += 1;
                        warn!(
                            "directory inode {} is reachable through more than one path; \
                             not descending again ({:?})",
                            dirent.ino,
                            String::from_utf8_lossy(dirent.name)
                        );
                    }
                    self.ancestors.remove(&dirent.ino);
                } else {
                    tree.stats.cycles += 1;
                    tree.stats.warnings += 1;
                    warn!(
                        "directory cycle detected at inode {} ({:?})",
                        dirent.ino,
                        String::from_utf8_lossy(dirent.name)
                    );
                }
            }

            path.pop();
        }
    }
}
