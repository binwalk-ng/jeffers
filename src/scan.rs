//! JFFS2 image scanning.

use std::collections::BTreeMap;

use log::{debug, warn};
use memchr::memmem::Finder;

use crate::error::{Error, Result};
use crate::node::{
    Dirent, Inode, JFFS2_MAGIC, JFFS2_OLD_MAGIC, NODE_HEADER_SIZE, NodeHeader, NodeType,
};
use crate::structures::Endianness;
use crate::structures::dyn_endian::U16;
use zerocopy::FromBytes;

/// Statistics collected while scanning an image.
#[derive(Debug, Default, Clone)]
pub struct ScanStats {
    /// Successfully recognised nodes.
    pub nodes: usize,
    /// Dirent nodes.
    pub dirents: usize,
    /// Inode nodes.
    pub inodes: usize,
    /// Cleanmarker nodes.
    pub cleanmarkers: usize,
    /// Padding nodes.
    pub padding: usize,
    /// Summary nodes.
    pub summaries: usize,
    /// Extended attribute nodes.
    pub xattrs: usize,
    /// Extended attribute reference nodes.
    pub xrefs: usize,
    /// Unknown node types.
    pub unknown: usize,
    /// Headers whose CRC did not match.
    pub header_crc_failures: usize,
    /// Nodes that were structurally invalid.
    pub malformed: usize,
    /// Nodes with non-fatal CRC mismatches.
    pub crc_warnings: usize,
    /// Nodes using the old JFFS2 magic value.
    pub old_magic: usize,
}

/// CRC verification policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CrcPolicy {
    /// Report mismatches as warnings (header failures still reject the node).
    #[default]
    Lenient,
    /// Treat any CRC mismatch as fatal.
    Strict,
    /// Skip node and payload CRC checks. Header CRCs still reject the node.
    Ignore,
}

/// Options controlling node scanning.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScanOptions {
    /// CRC verification policy.
    pub crc_policy: CrcPolicy,
}

/// Index of the nodes found in an image.
#[derive(Debug)]
pub struct NodeIndex<'a> {
    /// Detected byte order.
    pub endian: Endianness,
    /// Directory entries in image order.
    pub dirents: Vec<Dirent<'a>>,
    /// Inodes grouped by inode number, sorted by version.
    pub inodes: BTreeMap<u32, Vec<Inode>>,
    /// Scan statistics.
    pub stats: ScanStats,
}

impl NodeIndex<'_> {
    /// All inode versions for `ino`, oldest first.
    #[must_use]
    pub fn inodes_for(&self, ino: u32) -> Option<&[Inode]> {
        self.inodes.get(&ino).map(Vec::as_slice)
    }

    /// The newest inode version for `ino`.
    #[must_use]
    pub fn latest_inode(&self, ino: u32) -> Option<&Inode> {
        self.inodes.get(&ino).and_then(|nodes| {
            nodes
                .iter()
                .max_by_key(|node| (node.version, node.image_offset))
        })
    }
}

fn first_header_valid(image: &[u8], endian: Endianness) -> bool {
    let Some(bytes) = image.get(..NODE_HEADER_SIZE) else {
        return false;
    };
    let Some(header) = NodeHeader::parse(bytes, endian) else {
        return false;
    };
    header.magic_ok()
        && header.hdr_crc_ok
        && (NODE_HEADER_SIZE..=image.len()).contains(&(header.totlen as usize))
}

/// Detect the byte order of an image.
///
/// A magic value at the very start wins when the header there is valid.
/// Otherwise both byte orders are probed over the first MiB and the one with
/// more valid node headers wins.
#[must_use]
pub fn detect_endian(image: &[u8]) -> Endianness {
    if let Ok((raw, _)) = U16::ref_from_prefix(image) {
        let little = raw.get(Endianness::Little);
        if (little == JFFS2_MAGIC || little == JFFS2_OLD_MAGIC)
            && first_header_valid(image, Endianness::Little)
        {
            return Endianness::Little;
        }
        let big = raw.get(Endianness::Big);
        if (big == JFFS2_MAGIC || big == JFFS2_OLD_MAGIC)
            && first_header_valid(image, Endianness::Big)
        {
            return Endianness::Big;
        }
    }

    let probe_len = image.len().min(1 << 20);
    let probe = &image[..probe_len];
    let little = count_valid_headers(probe, Endianness::Little);
    let big = count_valid_headers(probe, Endianness::Big);
    if big > little {
        Endianness::Big
    } else {
        Endianness::Little
    }
}

const NEW_MAGIC_LE: [u8; 2] = JFFS2_MAGIC.to_le_bytes();
const NEW_MAGIC_BE: [u8; 2] = JFFS2_MAGIC.to_be_bytes();
const OLD_MAGIC_LE: [u8; 2] = JFFS2_OLD_MAGIC.to_le_bytes();
const OLD_MAGIC_BE: [u8; 2] = JFFS2_OLD_MAGIC.to_be_bytes();

enum CrcGate {
    Proceed,
    SkipNode,
}

fn crc_gate(
    ok: bool,
    policy: CrcPolicy,
    stats: &mut ScanStats,
    offset: usize,
    what: &str,
    header: bool,
) -> Result<CrcGate> {
    if ok {
        return Ok(CrcGate::Proceed);
    }
    if header {
        stats.header_crc_failures += 1;
        if policy == CrcPolicy::Strict {
            return Err(Error::CrcMismatch {
                offset: offset as u64,
                reason: format!("{what} CRC mismatch"),
            });
        }
        debug!("0x{offset:08X}: {what} CRC mismatch");
        return Ok(CrcGate::SkipNode);
    }
    if policy == CrcPolicy::Ignore {
        return Ok(CrcGate::Proceed);
    }
    if policy == CrcPolicy::Strict {
        return Err(Error::CrcMismatch {
            offset: offset as u64,
            reason: format!("{what} CRC mismatch"),
        });
    }
    stats.crc_warnings += 1;
    warn!("0x{offset:08X}: {what} CRC mismatch");
    Ok(CrcGate::Proceed)
}

#[derive(Clone, Copy)]
enum MagicNext {
    Unsearched,
    At(usize),
    Exhausted,
}

struct MagicFinders<'a> {
    new_magic: Finder<'a>,
    old_magic: Finder<'a>,
    new_next: MagicNext,
    old_next: MagicNext,
}

impl MagicFinders<'_> {
    fn new(endian: Endianness) -> Self {
        match endian {
            Endianness::Little => Self {
                new_magic: Finder::new(&NEW_MAGIC_LE),
                old_magic: Finder::new(&OLD_MAGIC_LE),
                new_next: MagicNext::Unsearched,
                old_next: MagicNext::Unsearched,
            },
            Endianness::Big => Self {
                new_magic: Finder::new(&NEW_MAGIC_BE),
                old_magic: Finder::new(&OLD_MAGIC_BE),
                new_next: MagicNext::Unsearched,
                old_next: MagicNext::Unsearched,
            },
        }
    }

    fn next_offset(&mut self, image: &[u8], pos: usize) -> Option<usize> {
        // Cache each pattern's next hit so a pattern that never occurs is
        // scanned for once, not once per node.
        refresh(&mut self.new_next, &self.new_magic, image, pos);
        refresh(&mut self.old_next, &self.old_magic, image, pos);
        match (self.new_next, self.old_next) {
            (MagicNext::At(a), MagicNext::At(b)) => Some(a.min(b)),
            (MagicNext::At(a), _) => Some(a),
            (_, MagicNext::At(b)) => Some(b),
            _ => None,
        }
    }
}

/// Advance a cached next-hit. Requires `pos <= image.len()`, non-decreasing
/// `pos`, and the same `image` slice for the lifetime of the cache.
fn refresh(cache: &mut MagicNext, finder: &Finder<'_>, image: &[u8], pos: usize) {
    debug_assert!(pos <= image.len());
    if matches!(cache, MagicNext::At(next) if *next >= pos) {
        return;
    }
    if matches!(cache, MagicNext::Exhausted) {
        return;
    }
    *cache = finder
        .find(&image[pos..])
        .map_or(MagicNext::Exhausted, |found| MagicNext::At(pos + found));
}

/// Scan an image and collect its nodes.
///
/// # Errors
///
/// Returns an error if no valid JFFS2 node could be found in the image.
pub fn scan(image: &[u8], endian: Endianness) -> Result<NodeIndex<'_>> {
    scan_with_options(image, endian, ScanOptions::default())
}

/// Scan an image with explicit CRC handling options.
///
/// # Errors
///
/// Returns an error if no valid JFFS2 node could be found. With
/// [`CrcPolicy::Strict`], a CRC mismatch also aborts the scan.
#[allow(clippy::too_many_lines)]
pub fn scan_with_options(
    image: &[u8],
    endian: Endianness,
    options: ScanOptions,
) -> Result<NodeIndex<'_>> {
    let mut stats = ScanStats::default();
    let mut dirents = Vec::new();
    let mut inodes: BTreeMap<u32, Vec<Inode>> = BTreeMap::new();
    let mut finders = MagicFinders::new(endian);

    let mut pos = 0usize;
    while pos < image.len() {
        let Some(offset) = finders.next_offset(image, pos) else {
            break;
        };

        if offset + NODE_HEADER_SIZE > image.len() {
            break;
        }

        let header_bytes = &image[offset..offset + NODE_HEADER_SIZE];
        let Some(header) = NodeHeader::parse(header_bytes, endian) else {
            pos = offset + 1;
            continue;
        };

        if !header.magic_ok() {
            pos = offset + 1;
            continue;
        }

        if matches!(
            crc_gate(
                header.hdr_crc_ok,
                options.crc_policy,
                &mut stats,
                offset,
                "node header",
                true,
            )?,
            CrcGate::SkipNode
        ) {
            pos = offset + 1;
            continue;
        }

        if header.magic == JFFS2_OLD_MAGIC {
            stats.old_magic += 1;
        }

        let totlen = header.totlen as usize;
        if totlen < NODE_HEADER_SIZE {
            stats.malformed += 1;
            debug!("0x{offset:08X}: total length {totlen} is too small");
            pos = offset + 1;
            continue;
        }

        let Some(end) = offset.checked_add(totlen) else {
            stats.malformed += 1;
            pos = offset + 1;
            continue;
        };
        if end > image.len() {
            stats.malformed += 1;
            debug!("0x{offset:08X}: node extends past end of image");
            pos = offset + 1;
            continue;
        }

        let node = &image[offset..end];
        match NodeType::from_raw(header.nodetype) {
            NodeType::Dirent => match Dirent::parse(node, offset as u64, endian) {
                Ok(dirent) => {
                    crc_gate(
                        dirent.node_crc_ok,
                        options.crc_policy,
                        &mut stats,
                        offset,
                        "dirent node",
                        false,
                    )?;
                    crc_gate(
                        dirent.name_crc_ok,
                        options.crc_policy,
                        &mut stats,
                        offset,
                        "dirent name",
                        false,
                    )?;
                    stats.dirents += 1;
                    stats.nodes += 1;
                    dirents.push(dirent);
                }
                Err(err) => {
                    stats.malformed += 1;
                    warn!("0x{offset:08X}: skipping malformed dirent: {err}");
                }
            },
            NodeType::Inode => match Inode::parse(node, offset as u64, endian) {
                Ok(inode) => {
                    crc_gate(
                        inode.node_crc_ok,
                        options.crc_policy,
                        &mut stats,
                        offset,
                        "inode node",
                        false,
                    )?;
                    stats.inodes += 1;
                    stats.nodes += 1;
                    inodes.entry(inode.ino).or_default().push(inode);
                }
                Err(err) => {
                    stats.malformed += 1;
                    warn!("0x{offset:08X}: skipping malformed inode: {err}");
                }
            },
            NodeType::Cleanmarker => {
                stats.cleanmarkers += 1;
                stats.nodes += 1;
            }
            NodeType::Padding => {
                stats.padding += 1;
                stats.nodes += 1;
            }
            NodeType::Summary => {
                stats.summaries += 1;
                stats.nodes += 1;
            }
            NodeType::Xattr => {
                stats.xattrs += 1;
                stats.nodes += 1;
            }
            NodeType::Xref => {
                stats.xrefs += 1;
                stats.nodes += 1;
            }
            NodeType::Unknown(nodetype) => {
                stats.unknown += 1;
                stats.nodes += 1;
                debug!("0x{offset:08X}: unknown node type {nodetype:#06x}");
            }
        }

        let padded = totlen.checked_next_multiple_of(4).unwrap_or(usize::MAX);
        pos = offset.saturating_add(padded.max(1));
    }

    for versions in inodes.values_mut() {
        versions.sort_by_key(|inode| (inode.version, inode.image_offset));
    }

    if stats.nodes == 0 {
        return Err(Error::InvalidImage(
            "no valid JFFS2 nodes were found".into(),
        ));
    }

    Ok(NodeIndex {
        endian,
        dirents,
        inodes,
        stats,
    })
}

fn count_valid_headers(image: &[u8], endian: Endianness) -> usize {
    let mut finders = MagicFinders::new(endian);
    let mut count = 0usize;
    let mut pos = 0usize;
    while pos < image.len() && count < 128 {
        let Some(offset) = finders.next_offset(image, pos) else {
            break;
        };

        if offset + NODE_HEADER_SIZE > image.len() {
            break;
        }
        let bytes = &image[offset..offset + NODE_HEADER_SIZE];
        let Some(header) = NodeHeader::parse(bytes, endian) else {
            pos = offset + 1;
            continue;
        };
        if header.magic_ok() && header.hdr_crc_ok && header.totlen as usize >= NODE_HEADER_SIZE {
            count += 1;
            let padded = (header.totlen as usize)
                .checked_next_multiple_of(4)
                .unwrap_or(usize::MAX);
            pos = offset.saturating_add(padded.max(1));
        } else {
            pos = offset + 1;
        }
    }
    count
}
