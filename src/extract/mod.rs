//! Safe extraction of a reconstructed JFFS2 filesystem.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use log::{debug, warn};

use crate::error::{Error, Result};
use crate::fs::inode::{InodeView, read_inode_data, write_inode_to_file};
use crate::fs::tree::{EntryKind, TreeStats, build_tree};
use crate::scan::{NodeIndex, ScanStats};

/// How to handle names that are invalid on the destination platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NamePolicy {
    /// Sanitize the name and continue.
    #[default]
    Sanitize,
    /// Skip the entry.
    Skip,
    /// Abort extraction.
    Error,
}

/// Extraction options.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct ExtractOptions {
    /// Overwrite existing outputs.
    pub force: bool,
    /// Treat CRC mismatches as fatal.
    pub strict_crc: bool,
    /// Skip non-header CRC verification.
    pub ignore_crc: bool,
    /// Restore Unix mode bits.
    pub preserve_mode: bool,
    /// Restore access and modification times.
    pub preserve_times: bool,
    /// Restore owner and group IDs where permitted.
    pub preserve_owner: bool,
    /// Maximum size of an in-memory reconstruction or output file. Zero means
    /// no limit.
    pub max_file_size: u64,
    /// Maximum decompressed size of a single inode extent. This bounds memory
    /// use independently of the reconstructed file size. Zero means no limit.
    pub max_extent_size: u64,
    /// Behaviour for names that cannot be represented on the host.
    pub name_policy: NamePolicy,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            force: false,
            strict_crc: false,
            ignore_crc: false,
            preserve_mode: true,
            preserve_times: true,
            preserve_owner: false,
            max_file_size: 1u64 << 30,
            max_extent_size: 64u64 << 20,
            name_policy: NamePolicy::default(),
        }
    }
}

/// Result of an extraction run.
#[derive(Debug, Clone)]
pub struct ExtractReport {
    /// Canonical destination directory.
    pub destination: PathBuf,
    /// Scan statistics.
    pub scan: ScanStats,
    /// Tree statistics.
    pub tree: TreeStats,
    /// Entries extracted successfully.
    pub extracted: usize,
    /// Entries skipped because of an error or policy.
    pub skipped: usize,
    /// Non-fatal warnings.
    pub warnings: usize,
}

struct DeferredDir {
    target: PathBuf,
    mode: u32,
    uid: u16,
    gid: u16,
    atime: u32,
    mtime: u32,
}

enum EntryOutcome {
    Extracted,
    Ignored,
}

/// Extract an indexed JFFS2 image into `dest`.
///
/// # Errors
///
/// Returns an error if the destination cannot be prepared. Per-entry failures
/// are recorded in the report and do not abort the extraction.
pub fn extract(
    image: &[u8],
    index: &NodeIndex,
    dest: &Path,
    options: &ExtractOptions,
) -> Result<ExtractReport> {
    let tree = build_tree(index);
    let destination = prepare_destination(dest, options.force)?;

    let mut report = ExtractReport {
        destination: destination.clone(),
        scan: index.stats.clone(),
        tree: tree.stats.clone(),
        extracted: 0,
        skipped: 0,
        warnings: tree.stats.warnings,
    };

    let mut dirs = Vec::new();

    for entry in &tree.entries {
        let Some(target) = target_path(&destination, &entry.path, options.name_policy)? else {
            report.skipped += 1;
            continue;
        };

        let result = (|| -> Result<EntryOutcome> {
            ensure_parent(&destination, &target)?;
            let Some(view) = index.inodes_for(entry.ino).and_then(InodeView::new) else {
                return Err(Error::InvalidImage(format!(
                    "missing inode {} for {}",
                    entry.ino,
                    format_path(&entry.path)
                )));
            };

            match entry.kind {
                EntryKind::Directory => {
                    ensure_directory(&target, options)?;
                    dirs.push(DeferredDir {
                        target,
                        mode: view.latest.mode,
                        uid: view.latest.uid,
                        gid: view.latest.gid,
                        atime: view.latest.atime,
                        mtime: view.latest.mtime,
                    });
                }
                EntryKind::File => {
                    extract_file(&target, image, &view, options)?;
                }
                EntryKind::Symlink => {
                    extract_symlink(&target, image, &view, options)?;
                }
                EntryKind::CharDevice | EntryKind::BlockDevice => {
                    extract_device(&target, image, &view, index.endian, entry.kind, options)?;
                }
                EntryKind::Fifo | EntryKind::Socket | EntryKind::Unknown => {
                    debug!(
                        "skipping {:?} entry {}",
                        entry.kind,
                        format_path(&entry.path)
                    );
                    return Ok(EntryOutcome::Ignored);
                }
            }
            Ok(EntryOutcome::Extracted)
        })();

        match result {
            Ok(EntryOutcome::Extracted) => {
                debug!("extracted {}", format_path(&entry.path));
                report.extracted += 1;
            }
            Ok(EntryOutcome::Ignored) => {
                report.skipped += 1;
            }
            Err(err) => {
                if options.strict_crc && matches!(err, Error::CrcMismatch { .. }) {
                    return Err(err);
                }
                warn!("{}: {err}", format_path(&entry.path));
                report.skipped += 1;
                report.warnings += 1;
            }
        }
    }

    // Apply directory metadata after all children have been created. This keeps
    // read-only directories from blocking extraction.
    for dir in dirs.into_iter().rev() {
        if let Err(err) = apply_metadata(
            &dir.target,
            dir.mode,
            dir.uid,
            dir.gid,
            dir.atime,
            dir.mtime,
            options,
        ) {
            warn!(
                "failed to apply metadata to {}: {err}",
                dir.target.display()
            );
            report.warnings += 1;
        }
    }

    Ok(report)
}

fn prepare_destination(dest: &Path, force: bool) -> Result<PathBuf> {
    let dest = if dest.is_absolute() {
        dest.to_path_buf()
    } else {
        std::env::current_dir()?.join(dest)
    };

    match fs::symlink_metadata(&dest) {
        Ok(meta) => {
            if !force {
                return Err(Error::DestinationExists(dest));
            }
            if meta.file_type().is_symlink() || !meta.is_dir() {
                remove_existing(&dest)?;
                fs::create_dir_all(&dest)?;
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(&dest)?;
        }
        Err(err) => return Err(err.into()),
    }

    Ok(dest.canonicalize()?)
}

fn remove_existing(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                fs::remove_dir_all(path)?;
            } else {
                fs::remove_file(path)?;
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

fn target_path(dest: &Path, components: &[Vec<u8>], policy: NamePolicy) -> Result<Option<PathBuf>> {
    let mut path = dest.to_path_buf();
    for component in components {
        match component_to_os(component, policy)? {
            Some(component) => path.push(component),
            None => return Ok(None),
        }
    }
    Ok(Some(path))
}

fn component_to_os(component: &[u8], policy: NamePolicy) -> Result<Option<OsString>> {
    if component.is_empty()
        || component == b"."
        || component == b".."
        || component.contains(&0)
        || component.contains(&b'/')
    {
        return invalid_name(component, policy);
    }

    #[cfg(windows)]
    {
        if component.contains(&b'\\') {
            return invalid_name(component, policy);
        }
        windows_component(component, policy)
    }

    #[cfg(not(windows))]
    {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            Ok(Some(OsString::from_vec(component.to_vec())))
        }
        #[cfg(not(unix))]
        {
            Ok(Some(OsString::from(
                String::from_utf8_lossy(component).into_owned(),
            )))
        }
    }
}

fn invalid_name(component: &[u8], policy: NamePolicy) -> Result<Option<OsString>> {
    match policy {
        NamePolicy::Sanitize => {
            warn!(
                "skipping unsafe name {:?}",
                String::from_utf8_lossy(component)
            );
            Ok(None)
        }
        NamePolicy::Skip => Ok(None),
        NamePolicy::Error => Err(Error::UnsafePath(format!(
            "{:?}",
            String::from_utf8_lossy(component)
        ))),
    }
}

/// Truncate a UTF-8 string to at most `max_bytes` without splitting a
/// character.
#[cfg(any(windows, test))]
fn truncate_name(mut name: String, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name;
    }

    let mut end = max_bytes;
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    name.truncate(end);
    name
}

#[cfg(windows)]
fn windows_component(component: &[u8], policy: NamePolicy) -> Result<Option<OsString>> {
    const INVALID: &[char] = &['<', '>', ':', '"', '|', '?', '*'];
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];

    let mut name = String::from_utf8_lossy(component).into_owned();
    if name
        .chars()
        .any(|ch| ch.is_control() || INVALID.contains(&ch))
    {
        if policy == NamePolicy::Error {
            return Err(Error::UnsafePath(name));
        }
        if policy == NamePolicy::Skip {
            return Ok(None);
        }
        name = name
            .chars()
            .map(|ch| {
                if ch.is_control() || INVALID.contains(&ch) {
                    '_'
                } else {
                    ch
                }
            })
            .collect();
        warn!("sanitized Windows-invalid name to {name:?}");
    }

    let trimmed = name.trim_end_matches([' ', '.']).to_owned();
    if trimmed.is_empty() {
        if policy == NamePolicy::Skip {
            return Ok(None);
        }
        if policy == NamePolicy::Error {
            return Err(Error::UnsafePath(name));
        }
        "_".clone_into(&mut name);
    } else if trimmed.len() != name.len() {
        if policy == NamePolicy::Error {
            return Err(Error::UnsafePath(name));
        }
        if policy == NamePolicy::Skip {
            return Ok(None);
        }
        warn!("trimmed trailing dots or spaces from Windows name {name:?}");
        name = trimmed;
    }

    let stem = name.split('.').next().unwrap_or(&name).to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        if policy == NamePolicy::Error {
            return Err(Error::UnsafePath(name));
        }
        if policy == NamePolicy::Skip {
            return Ok(None);
        }
        warn!("prefixed reserved Windows name {name:?}");
        name = format!("_{name}");
    }

    if name.len() > 255 {
        if policy == NamePolicy::Error {
            return Err(Error::UnsafePath(name));
        }
        if policy == NamePolicy::Skip {
            return Ok(None);
        }
        warn!("truncated overlong Windows name {name:?}");
        name = truncate_name(name, 255);
    }

    Ok(Some(OsString::from(name)))
}

fn ensure_parent(dest: &Path, target: &Path) -> Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| Error::UnsafePath(format!("path has no parent: {}", target.display())))?;
    let relative = parent.strip_prefix(dest).map_err(|_| {
        Error::UnsafePath(format!("path escapes destination: {}", target.display()))
    })?;

    let mut current = dest.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(Error::UnsafePath(format!(
                        "refusing to follow symlink {}",
                        current.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(Error::UnsafePath(format!(
                        "{} is not a directory",
                        current.display()
                    )));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current)?;
            }
            Err(err) => return Err(err.into()),
        }
    }

    Ok(())
}

fn ensure_directory(target: &Path, options: &ExtractOptions) -> Result<()> {
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                if !options.force {
                    return Err(Error::DestinationExists(target.to_path_buf()));
                }
                remove_existing(target)?;
                fs::create_dir(target)?;
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(target)?;
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

fn extract_file(
    target: &Path,
    image: &[u8],
    view: &InodeView<'_>,
    options: &ExtractOptions,
) -> Result<()> {
    if let Ok(_meta) = fs::symlink_metadata(target) {
        if !options.force {
            return Err(Error::DestinationExists(target.to_path_buf()));
        }
        remove_existing(target)?;
    }

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;

    if let Err(err) = write_inode_to_file(
        &mut file,
        image,
        view.nodes,
        u64::from(view.latest.isize),
        options,
    ) {
        drop(file);
        let _ = fs::remove_file(target);
        return Err(err);
    }

    if let Err(err) = apply_metadata(
        target,
        view.latest.mode,
        view.latest.uid,
        view.latest.gid,
        view.latest.atime,
        view.latest.mtime,
        options,
    ) {
        warn!("failed to apply metadata to {}: {err}", target.display());
    }

    Ok(())
}

/// Effective payload length for a symlink or device node.
///
/// Device nodes store their payload in `dsize`; their `isize` is zero. Old
/// symlink images can also leave `isize` at zero, in which case the extent's
/// `dsize` is the only length information available.
fn special_payload_size(view: &InodeView<'_>, prefer_isize: bool) -> u64 {
    if prefer_isize && view.latest.isize != 0 {
        return u64::from(view.latest.isize);
    }

    view.nodes
        .iter()
        .filter(|node| node.dsize > 0)
        .max_by_key(|node| (node.version, node.offset))
        .map_or(0, |node| u64::from(node.dsize))
}

fn extract_symlink(
    target: &Path,
    image: &[u8],
    view: &InodeView<'_>,
    options: &ExtractOptions,
) -> Result<()> {
    const MAX_SYMLINK_TARGET: u64 = 4096;

    let size = special_payload_size(view, true);
    if size > MAX_SYMLINK_TARGET {
        return Err(Error::LimitExceeded {
            value: size,
            limit: MAX_SYMLINK_TARGET,
        });
    }

    let data = read_inode_data(image, view.nodes, size, options)?;

    if let Ok(_meta) = fs::symlink_metadata(target) {
        if !options.force {
            return Err(Error::DestinationExists(target.to_path_buf()));
        }
        remove_existing(target)?;
    }

    let link_target = link_target_os(&data);
    create_symlink(&link_target, target)?;

    if options.preserve_times {
        let times = file_times(view.latest.atime, view.latest.mtime);
        if let Err(err) = std::fs::set_times_nofollow(target, times) {
            warn!("failed to set symlink times on {}: {err}", target.display());
        }
    }

    Ok(())
}

fn link_target_os(data: &[u8]) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(data.to_vec())
    }
    #[cfg(not(unix))]
    {
        OsString::from(String::from_utf8_lossy(data).into_owned())
    }
}

#[cfg(unix)]
fn create_symlink(link_target: &OsString, target: &Path) -> Result<()> {
    std::os::unix::fs::symlink(link_target, target)?;
    Ok(())
}

#[cfg(windows)]
fn create_symlink(link_target: &OsString, target: &Path) -> Result<()> {
    if std::os::windows::fs::symlink_file(link_target, target).is_err() {
        std::os::windows::fs::symlink_dir(link_target, target)?;
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn create_symlink(_link_target: &OsString, _target: &Path) -> Result<()> {
    Err(Error::UnsupportedPlatform("symlinks".into()))
}

#[cfg(all(
    unix,
    not(any(
        target_vendor = "apple",
        target_os = "espidf",
        target_os = "horizon",
        target_os = "vita",
        target_os = "wasi",
        target_os = "redox",
    ))
))]
fn extract_device(
    target: &Path,
    image: &[u8],
    view: &InodeView<'_>,
    endian: crate::structures::Endianness,
    kind: EntryKind,
    options: &ExtractOptions,
) -> Result<()> {
    use rustix::fs::{CWD, FileType, Mode, makedev, mknodat};

    use crate::node::decode_device;

    const MAX_DEVICE_PAYLOAD: u64 = 8;

    let size = special_payload_size(view, false);
    if size > MAX_DEVICE_PAYLOAD {
        return Err(Error::LimitExceeded {
            value: size,
            limit: MAX_DEVICE_PAYLOAD,
        });
    }

    let data = read_inode_data(image, view.nodes, size, options)?;
    let device = decode_device(&data, endian)
        .ok_or_else(|| Error::InvalidImage("invalid device node payload".into()))?;

    if let Ok(_meta) = fs::symlink_metadata(target) {
        if !options.force {
            return Err(Error::DestinationExists(target.to_path_buf()));
        }
        remove_existing(target)?;
    }

    let file_type = match kind {
        EntryKind::CharDevice => FileType::CharacterDevice,
        EntryKind::BlockDevice => FileType::BlockDevice,
        _ => {
            return Err(Error::InvalidImage(format!(
                "unexpected device kind {kind:?}"
            )));
        }
    };
    let mode_bits = u16::try_from(view.latest.mode & 0o7777).unwrap_or(0);
    let mode = Mode::from_bits_truncate(mode_bits.into());
    mknodat(
        CWD,
        target,
        file_type,
        mode,
        makedev(device.major, device.minor),
    )
    .map_err(|err| io::Error::from_raw_os_error(err.raw_os_error()))?;

    if let Err(err) = apply_metadata(
        target,
        view.latest.mode,
        view.latest.uid,
        view.latest.gid,
        view.latest.atime,
        view.latest.mtime,
        options,
    ) {
        warn!("failed to apply metadata to {}: {err}", target.display());
    }

    Ok(())
}

#[cfg(not(all(
    unix,
    not(any(
        target_vendor = "apple",
        target_os = "espidf",
        target_os = "horizon",
        target_os = "vita",
        target_os = "wasi",
        target_os = "redox",
    ))
)))]
fn extract_device(
    _target: &Path,
    _image: &[u8],
    _view: &InodeView<'_>,
    _endian: crate::structures::Endianness,
    _kind: EntryKind,
    _options: &ExtractOptions,
) -> Result<()> {
    Err(Error::UnsupportedPlatform("device nodes".into()))
}

#[cfg(unix)]
fn apply_metadata(
    path: &Path,
    mode: u32,
    uid: u16,
    gid: u16,
    atime: u32,
    mtime: u32,
    options: &ExtractOptions,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if options.preserve_mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777))?;
    }

    if options.preserve_owner
        && let Err(err) = std::os::unix::fs::chown(path, Some(u32::from(uid)), Some(u32::from(gid)))
    {
        warn!("failed to chown {}: {err}", path.display());
    }

    set_times(path, atime, mtime, options)?;
    Ok(())
}

#[cfg(not(unix))]
fn apply_metadata(
    path: &Path,
    mode: u32,
    _uid: u16,
    _gid: u16,
    atime: u32,
    mtime: u32,
    options: &ExtractOptions,
) -> Result<()> {
    if options.preserve_mode {
        let metadata = fs::metadata(path)?;
        let mut permissions = metadata.permissions();
        permissions.set_readonly(mode & 0o222 == 0);
        fs::set_permissions(path, permissions)?;
    }

    set_times(path, atime, mtime, options)?;
    Ok(())
}

fn set_times(path: &Path, atime: u32, mtime: u32, options: &ExtractOptions) -> Result<()> {
    if !options.preserve_times {
        return Ok(());
    }
    std::fs::set_times(path, file_times(atime, mtime))?;
    Ok(())
}

fn file_times(atime: u32, mtime: u32) -> std::fs::FileTimes {
    use std::time::{Duration, SystemTime};

    let atime = SystemTime::UNIX_EPOCH + Duration::from_secs(u64::from(atime));
    let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(u64::from(mtime));
    std::fs::FileTimes::new()
        .set_accessed(atime)
        .set_modified(mtime)
}

pub(crate) fn format_path(components: &[Vec<u8>]) -> String {
    components
        .iter()
        .map(|component| String::from_utf8_lossy(component))
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::Inode;

    fn inode(version: u32, isize: u32, dsize: u32) -> Inode {
        Inode {
            ino: 1,
            version,
            mode: 0,
            uid: 0,
            gid: 0,
            isize,
            atime: 0,
            mtime: 0,
            ctime: 0,
            offset: 0,
            csize: dsize,
            dsize,
            compr: 0,
            usercompr: 0,
            flags: 0,
            data_crc: 0,
            node_crc_ok: true,
            data_range: 0..0,
        }
    }

    #[test]
    fn device_payload_size_uses_dsize() {
        let nodes = [inode(1, 0, 2)];
        let view = InodeView::new(&nodes).expect("view");
        assert_eq!(special_payload_size(&view, false), 2);
    }

    #[test]
    fn symlink_payload_size_falls_back_to_dsize() {
        let nodes = [inode(1, 0, 6)];
        let view = InodeView::new(&nodes).expect("view");
        assert_eq!(special_payload_size(&view, true), 6);
    }

    #[test]
    fn symlink_payload_size_prefers_nonzero_isize() {
        let nodes = [inode(1, 6, 6)];
        let view = InodeView::new(&nodes).expect("view");
        assert_eq!(special_payload_size(&view, true), 6);
    }

    #[test]
    fn special_payload_size_uses_newest_data_extent() {
        let nodes = [inode(1, 0, 2), inode(2, 0, 4)];
        let view = InodeView::new(&nodes).expect("view");
        assert_eq!(special_payload_size(&view, false), 4);
    }

    #[test]
    fn truncate_name_does_not_split_utf8() {
        let mut name = "a".repeat(200);
        name.push('é'); // Two bytes, occupying 200..202.
        assert_eq!(truncate_name(name, 201), "a".repeat(200));
    }
}
