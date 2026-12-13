//! End-to-end extraction tests against synthetic JFFS2 images.

mod common;

use std::fs;
use std::io::Write;
use std::num::NonZeroU64;
use std::path::PathBuf;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use jeffers::compression::{
    COMPR_LZMA, COMPR_LZMA_NO_SIZE, COMPR_LZO, COMPR_RTIME, COMPR_RUBINMIPS, COMPR_ZLIB,
};
use jeffers::node::NODETYPE_INODE;
use jeffers::scan::{CrcPolicy, ScanOptions, scan_with_options};
use jeffers::structures::Endianness;
use jeffers::{ExtractOptions, ExtractReport, NamePolicy, detect_endian, extract, scan};
use tempfile::TempDir;

use common::{DT_REG, ImageBuilder, InodeSpec};

struct Extraction {
    _temp: TempDir,
    dest: PathBuf,
    report: ExtractReport,
}

impl Extraction {
    fn path(&self, relative: &str) -> PathBuf {
        self.dest.join(relative)
    }
}

fn run(image: &[u8], options: &ExtractOptions) -> Extraction {
    let index = scan(image, detect_endian(image)).expect("scan succeeds");
    let temp = tempfile::tempdir().expect("temp dir");
    let dest = temp.path().join("out");
    let report = extract(image, &index, &dest, options).expect("extract succeeds");
    Extraction {
        _temp: temp,
        dest,
        report,
    }
}

fn base_image(endian: Endianness) -> ImageBuilder {
    let mut builder = ImageBuilder::new(endian);
    builder.inode(&InodeSpec::dir(1));
    builder
}

#[test]
fn extracts_nested_files_in_both_byte_orders() {
    for endian in [Endianness::Little, Endianness::Big] {
        let mut builder = base_image(endian);
        builder.add_dir(1, b"sub", 2);
        builder.add_file(1, b"hello.txt", 3, b"hello world");
        builder.add_file(2, b"nested.bin", 4, &[0, 1, 2, 0xff]);

        let Extraction {
            _temp,
            dest,
            report,
        } = run(&builder.finish(), &ExtractOptions::default());

        assert_eq!(report.skipped, 0);
        assert_eq!(
            fs::read(dest.join("hello.txt")).expect("hello.txt"),
            b"hello world"
        );
        assert_eq!(
            fs::read(dest.join("sub").join("nested.bin")).expect("nested.bin"),
            [0, 1, 2, 0xff]
        );
    }
}

#[test]
fn honors_deletion_dirents() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"gone", DT_REG);
    builder.inode(&InodeSpec::file(3, b"deleted"));
    builder.delete(1, b"gone", 2);
    builder.add_file(1, b"kept", 4, b"keep me");

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(!extraction.path("gone").exists());
    assert_eq!(fs::read(extraction.path("kept")).expect("kept"), b"keep me");
}

#[test]
fn newest_inode_version_wins_and_truncates_stale_data() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"versioned", DT_REG);
    builder.inode(&InodeSpec::file(3, b"this is the old, longer content").with_version(1));
    builder.inode(&InodeSpec::file(3, b"new").with_version(2));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(
        fs::read(extraction.path("versioned")).expect("versioned"),
        b"new"
    );
}

#[test]
fn reconstructs_file_from_multiple_extents() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"joined", DT_REG);
    builder.inode(&InodeSpec::file(3, b"hello").with_version(1).with_isize(10));
    builder.inode(
        &InodeSpec::file(3, b"world")
            .with_version(2)
            .with_offset(5)
            .with_isize(10),
    );

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(
        fs::read(extraction.path("joined")).expect("joined"),
        b"helloworld"
    );
}

#[test]
fn reconstructs_file_from_mixed_codec_extents() {
    // Every extent of one file goes through the shared decoder in sequence,
    // including zlib again after other codecs have used the same buffer.
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(b"zlib|").expect("encode");
    let zlib_first = encoder.finish().expect("finish");
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(b"|zlib-again").expect("encode");
    let zlib_second = encoder.finish().expect("finish");
    // liblzo2's lzo1x_1 output for "hello, lzo world!".
    let lzo = [
        34, 104, 101, 108, 108, 111, 44, 32, 108, 122, 111, 32, 119, 111, 114, 108, 100, 33, 17, 0,
        0,
    ];
    let rtime = [b'a', 0, b'b', 0, b'c', 0];

    let mut expected = Vec::new();
    expected.extend_from_slice(b"zlib|");
    expected.extend_from_slice(b"raw|");
    expected.extend_from_slice(&[0, 0, 0, 0]);
    expected.extend_from_slice(b"hello, lzo world!");
    expected.extend_from_slice(b"abc");
    expected.extend_from_slice(b"|zlib-again");
    let total = u32::try_from(expected.len()).expect("test content is small");

    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"mixed", DT_REG);
    let mut offset = 0;
    let mut add = |builder: &mut ImageBuilder, version: u32, spec: InodeSpec<'_>| {
        let len = spec.dsize;
        builder.inode(
            &spec
                .with_version(version)
                .with_offset(offset)
                .with_isize(total),
        );
        offset += len;
    };
    add(
        &mut builder,
        1,
        InodeSpec::compressed(3, COMPR_ZLIB, &zlib_first, b"zlib|"),
    );
    add(&mut builder, 2, InodeSpec::file(3, b"raw|"));
    add(&mut builder, 3, InodeSpec::zeros(3, 4));
    add(
        &mut builder,
        4,
        InodeSpec::compressed(3, COMPR_LZO, &lzo, b"hello, lzo world!"),
    );
    add(
        &mut builder,
        5,
        InodeSpec::compressed(3, COMPR_RTIME, &rtime, b"abc"),
    );
    add(
        &mut builder,
        6,
        InodeSpec::compressed(3, COMPR_ZLIB, &zlib_second, b"|zlib-again"),
    );

    let extraction = run(&builder.finish(), &ExtractOptions::default());
    assert_eq!(extraction.report.skipped, 0);
    assert_eq!(fs::read(extraction.path("mixed")).expect("mixed"), expected);
}

#[test]
fn decompresses_supported_codecs() {
    let mut builder = base_image(Endianness::Little);

    builder.dirent(1, 1, 3, b"zeros", DT_REG);
    builder.inode(&InodeSpec::zeros(3, 4096));

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(b"zlib compressed payload")
        .expect("encode");
    let zlib = encoder.finish().expect("finish");
    builder.dirent(1, 1, 4, b"zlib", DT_REG);
    builder.inode(&InodeSpec::compressed(
        4,
        COMPR_ZLIB,
        &zlib,
        b"zlib compressed payload",
    ));

    // liblzo2's lzo1x_1 output for "hello, lzo world!".
    let lzo = [
        34, 104, 101, 108, 108, 111, 44, 32, 108, 122, 111, 32, 119, 111, 114, 108, 100, 33, 17, 0,
        0,
    ];
    builder.dirent(1, 1, 5, b"lzo", DT_REG);
    builder.inode(&InodeSpec::compressed(
        5,
        COMPR_LZO,
        &lzo,
        b"hello, lzo world!",
    ));

    // Three literals with zero repeat counts.
    let rtime = [b'a', 0, b'b', 0, b'c', 0];
    builder.dirent(1, 1, 6, b"rtime", DT_REG);
    builder.inode(&InodeSpec::compressed(6, COMPR_RTIME, &rtime, b"abc"));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(
        fs::read(extraction.path("zeros")).expect("zeros"),
        vec![0; 4096]
    );
    assert_eq!(
        fs::read(extraction.path("zlib")).expect("zlib"),
        b"zlib compressed payload"
    );
    assert_eq!(
        fs::read(extraction.path("lzo")).expect("lzo"),
        b"hello, lzo world!"
    );
    assert_eq!(fs::read(extraction.path("rtime")).expect("rtime"), b"abc");
}

/// Raw LZMA stream for `LZMA_TEXT` with `lc=0, lp=0, pb=0, dict=8 KiB`.
const LZMA_BLOCK: &[u8] = &[
    0x00, 0x34, 0x1a, 0x72, 0x61, 0x72, 0x04, 0x50, 0x51, 0x2e, 0x87, 0xf5, 0x04, 0x32, 0xe2, 0x03,
    0x78, 0xce, 0xca, 0x8c, 0xff, 0xff, 0xd5, 0xae, 0x00, 0x00,
];
const LZMA_TEXT: &[u8] = b"hello jffs2 lzma";

#[test]
fn decompresses_both_lzma_variants() {
    let mut builder = base_image(Endianness::Little);

    builder.dirent(1, 1, 3, b"lzma", DT_REG);
    builder.inode(&InodeSpec::compressed(3, COMPR_LZMA, LZMA_BLOCK, LZMA_TEXT));

    let mut partial = vec![0x00, 0x00, 0x20, 0x00, 0x00];
    partial.extend_from_slice(LZMA_BLOCK);
    builder.dirent(1, 1, 4, b"lzma_no_size", DT_REG);
    builder.inode(&InodeSpec::compressed(
        4,
        COMPR_LZMA_NO_SIZE,
        &partial,
        LZMA_TEXT,
    ));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(fs::read(extraction.path("lzma")).expect("lzma"), LZMA_TEXT);
    assert_eq!(
        fs::read(extraction.path("lzma_no_size")).expect("lzma_no_size"),
        LZMA_TEXT
    );
}

#[test]
fn caps_extent_size_independently_of_file_size() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"huge", DT_REG);
    builder.inode(&InodeSpec::zeros(3, 1 << 20).with_isize(1));

    let extraction = run(
        &builder.finish(),
        &ExtractOptions {
            max_extent_size: NonZeroU64::new(1024),
            ..ExtractOptions::default()
        },
    );

    assert!(extraction.report.skipped >= 1);
    assert!(!extraction.path("huge").exists());
}

#[test]
fn truncates_large_zero_extent_to_the_file_size() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"truncated", DT_REG);
    // A 1 MiB zero extent left over from before a truncation to one byte.
    // Default limits must accept this without materialising the whole extent.
    builder.inode(&InodeSpec::zeros(3, 1 << 20).with_isize(1));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(extraction.report.skipped, 0);
    assert_eq!(
        fs::read(extraction.path("truncated")).expect("truncated"),
        [0]
    );
}

#[test]
fn name_policy_error_aborts_on_unsafe_names() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"..", DT_REG);
    builder.inode(&InodeSpec::file(3, b"evil"));

    let image = builder.finish();
    let index = scan(&image, detect_endian(&image)).expect("scan succeeds");
    let temp = tempfile::tempdir().expect("temp dir");
    let options = ExtractOptions {
        name_policy: NamePolicy::Error,
        ..ExtractOptions::default()
    };

    let err = extract(&image, &index, &temp.path().join("out"), &options)
        .expect_err("unsafe name should abort");
    assert!(matches!(err, jeffers::Error::UnsafePath(_)));
}

#[test]
fn orphan_dirents_are_extracted_at_relative_paths() {
    let mut builder = ImageBuilder::new(Endianness::Little);
    builder.dirent(99, 1, 3, b"orphan", DT_REG);
    builder.inode(&InodeSpec::file(3, b"orphan"));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(extraction.report.skipped, 0);
    assert!(extraction.report.tree.orphans >= 1);
    assert_eq!(
        fs::read(extraction.path("orphan")).expect("orphan"),
        b"orphan"
    );
}

#[test]
fn orphan_parent_chain_is_used_as_relative_path() {
    let mut builder = ImageBuilder::new(Endianness::Little);
    builder.dirent(1, 1, 2, b"known", common::DT_DIR);
    builder.inode(&InodeSpec::dir(2));
    builder.dirent(99, 1, 3, b"lost", common::DT_DIR);
    builder.inode(&InodeSpec::dir(3));
    builder.dirent(3, 1, 4, b"child", DT_REG);
    builder.inode(&InodeSpec::file(4, b"content"));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(
        fs::read(extraction.path("lost/child")).expect("lost/child"),
        b"content"
    );
}

#[test]
fn orphan_directory_cycles_terminate() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(3, 1, 2, b"loop", common::DT_DIR);
    builder.inode(&InodeSpec::dir(2));
    builder.dirent(2, 1, 3, b"back", common::DT_DIR);
    builder.inode(&InodeSpec::dir(3));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(extraction.report.tree.entries <= 2);
    assert!(extraction.path("back/loop").is_dir());
    assert!(extraction.path("loop/back").is_dir());
}

#[test]
fn rename_does_not_leave_the_old_name_behind() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"old", DT_REG);
    builder.dirent(1, 2, 3, b"new", DT_REG);
    builder.delete(1, b"old", 3);
    builder.inode(&InodeSpec::file(3, b"content"));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(!extraction.path("old").exists());
    assert_eq!(fs::read(extraction.path("new")).expect("new"), b"content");
}

#[test]
fn accepts_old_magic_nodes() {
    let mut builder = ImageBuilder::new(Endianness::Little);
    builder.use_old_magic();
    builder.inode(&InodeSpec::dir(1));
    builder.add_file(1, b"file", 3, b"old magic");

    let image = builder.finish();
    assert_eq!(detect_endian(&image), Endianness::Little);

    let index = scan(&image, Endianness::Little).expect("scan succeeds");
    assert!(index.stats.old_magic >= 1);

    let extraction = run(&image, &ExtractOptions::default());
    assert_eq!(
        fs::read(extraction.path("file")).expect("file"),
        b"old magic"
    );
}

#[test]
fn invalid_device_payload_is_skipped() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"dev", DT_REG);
    builder.inode(&InodeSpec::file(3, b"\x00").with_mode(0o020_644));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(extraction.report.skipped >= 1);
    assert!(!extraction.path("dev").exists());
}

#[test]
fn skips_unsafe_names_without_escaping_destination() {
    let mut builder = base_image(Endianness::Little);
    for (ino, name) in [(3u32, b".." as &[u8]), (4, b"a/b"), (5, b"/absolute")] {
        builder.dirent(1, 1, ino, name, DT_REG);
        builder.inode(&InodeSpec::file(ino, b"evil"));
    }

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(extraction.report.skipped, 3);
    assert_eq!(
        fs::read_dir(&extraction.dest).expect("dest").count(),
        0,
        "unsafe names created entries"
    );
}

#[test]
fn strict_crc_rejects_corrupt_extents() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"bad", DT_REG);
    builder.inode(&InodeSpec::file(3, b"data").with_data_crc(0));

    let image = builder.finish();
    let lenient = run(&image, &ExtractOptions::default());
    assert_eq!(fs::read(lenient.path("bad")).expect("bad"), b"data");

    let index = scan(&image, detect_endian(&image)).expect("scan succeeds");
    let temp = tempfile::tempdir().expect("temp dir");
    let err = extract(
        &image,
        &index,
        &temp.path().join("out"),
        &ExtractOptions {
            crc_policy: CrcPolicy::Strict,
            ..ExtractOptions::default()
        },
    )
    .expect_err("strict CRC must abort");
    assert!(matches!(err, jeffers::Error::CrcMismatch { .. }));
}

#[test]
fn strict_crc_ignores_fully_overwritten_extents() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"file", DT_REG);
    builder.inode(
        &InodeSpec::file(3, b"obsolete")
            .with_version(1)
            .with_isize(4)
            .with_data_crc(0),
    );
    builder.inode(&InodeSpec::file(3, b"new!").with_version(2));

    let extraction = run(
        &builder.finish(),
        &ExtractOptions {
            crc_policy: CrcPolicy::Strict,
            ..ExtractOptions::default()
        },
    );

    assert_eq!(extraction.report.skipped, 0);
    assert_eq!(fs::read(extraction.path("file")).expect("file"), b"new!");
}

#[cfg(unix)]
#[test]
fn extracts_symlinks() {
    let mut builder = base_image(Endianness::Little);
    builder.add_file(1, b"hello.txt", 3, b"hello world");
    builder.add_symlink(1, b"link", 4, b"hello.txt");

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(
        fs::read_link(extraction.path("link")).expect("link"),
        std::path::Path::new("hello.txt")
    );
    assert_eq!(
        fs::read(extraction.path("link")).expect("read through link"),
        b"hello world"
    );
}

#[cfg(unix)]
#[test]
fn extracts_legacy_symlink_with_zero_isize() {
    let mut builder = base_image(Endianness::Little);
    builder.add_file(1, b"hello.txt", 3, b"hello world");
    builder.dirent(1, 1, 4, b"link", common::DT_LNK);
    builder.inode(&InodeSpec::symlink(4, b"hello.txt").with_isize(0));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(extraction.report.skipped, 0);
    assert_eq!(
        fs::read_link(extraction.path("link")).expect("link"),
        std::path::Path::new("hello.txt")
    );
}

#[test]
fn renamed_directories_do_not_duplicate_subtrees() {
    const DEPTH: u32 = 20;

    let mut builder = base_image(Endianness::Little);
    // Every name below the root points at the same inode as its sibling, but
    // with a lower version. Only the newest name per inode may be materialised.
    builder.dirent(1, 1, 2, b"a", common::DT_DIR);
    builder.dirent(1, 2, 2, b"b", common::DT_DIR);
    builder.delete(1, b"a", 2);
    builder.inode(&InodeSpec::dir(2));

    let mut current = 2;
    for _ in 0..DEPTH {
        let next = current + 1;
        builder.dirent(current, 1, next, b"x", common::DT_DIR);
        builder.dirent(current, 2, next, b"y", common::DT_DIR);
        builder.delete(current, b"x", 2);
        builder.inode(&InodeSpec::dir(next));
        current = next;
    }

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(extraction.report.tree.entries, DEPTH as usize + 1);
    assert!(!extraction.path("a").exists());
    assert!(extraction.path("b").is_dir());
    let deepest = format!("b/{}", "y/".repeat(DEPTH as usize - 1) + "y");
    assert!(extraction.path(&deepest).is_dir());
}

#[test]
fn scans_reference_images_with_mtd_crc() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");

    let device = fs::read(dir.join("device.jffs2")).expect("device fixture");
    let index = scan(&device, detect_endian(&device)).expect("device fixture scans");
    let inode = index
        .inodes_for(3)
        .and_then(|nodes| nodes.iter().find(|node| node.dsize > 0))
        .expect("device payload inode");
    assert_eq!(inode.isize, 0, "device payload is stored in dsize");
    assert_eq!(inode.dsize, 2);
    assert!(
        jeffers::node::decode_device(&device[inode.data_range.clone()], index.endian).is_some(),
        "device payload did not decode"
    );

    #[cfg(unix)]
    {
        let symlink = fs::read(dir.join("symlink.jffs2")).expect("symlink fixture");
        let temp = tempfile::tempdir().expect("temp dir");
        let index = scan(&symlink, detect_endian(&symlink)).expect("symlink fixture scans");
        let dest = temp.path().join("out");
        let report = extract(&symlink, &index, &dest, &ExtractOptions::default())
            .expect("symlink fixture extracts");
        assert_eq!(report.skipped, 0);
        assert_eq!(
            fs::read_link(dest.join("link")).expect("link"),
            std::path::Path::new("target")
        );
    }
}

#[test]
fn force_does_not_delete_existing_directory_trees() {
    let mut builder = base_image(Endianness::Little);
    builder.add_file(1, b"hello.txt", 3, b"hello world");
    builder.add_symlink(1, b"link", 4, b"hello.txt");
    let image = builder.finish();

    let index = scan(&image, detect_endian(&image)).expect("scan succeeds");
    let temp = tempfile::tempdir().expect("temp dir");
    let dest = temp.path().join("out");
    fs::create_dir_all(dest.join("hello.txt")).expect("hello.txt dir");
    fs::write(dest.join("hello.txt").join("precious.txt"), b"keep me").expect("precious");
    fs::create_dir_all(dest.join("link")).expect("link dir");
    fs::write(dest.join("link").join("precious.txt"), b"keep me too").expect("precious");

    let report = extract(
        &image,
        &index,
        &dest,
        &ExtractOptions {
            force: true,
            ..ExtractOptions::default()
        },
    )
    .expect("extract succeeds");

    assert!(report.skipped >= 2, "collisions should be skipped");
    assert!(dest.join("hello.txt").is_dir());
    assert_eq!(
        fs::read(dest.join("hello.txt").join("precious.txt")).expect("precious"),
        b"keep me"
    );
    assert!(dest.join("link").is_dir());
    assert_eq!(
        fs::read(dest.join("link").join("precious.txt")).expect("precious"),
        b"keep me too"
    );
}

#[test]
fn header_crc_policy_is_honored() {
    let mut builder = base_image(Endianness::Little);
    builder.raw_header(NODETYPE_INODE, 12, true);
    builder.add_file(1, b"file", 3, b"data");
    let image = builder.finish();

    let strict = scan_with_options(
        &image,
        Endianness::Little,
        ScanOptions {
            crc_policy: CrcPolicy::Strict,
        },
    );
    assert!(matches!(strict, Err(jeffers::Error::CrcMismatch { .. })));

    for policy in [CrcPolicy::Lenient, CrcPolicy::Ignore] {
        let index = scan_with_options(
            &image,
            Endianness::Little,
            ScanOptions { crc_policy: policy },
        )
        .expect("scan succeeds");
        assert_eq!(index.stats.header_crc_failures, 1);
        assert_eq!(index.stats.nodes, 3);
    }
}

#[test]
fn detect_endian_handles_garbage_and_probe_limits() {
    assert_eq!(detect_endian(b""), Endianness::Little);
    assert_eq!(detect_endian(b"garbage, no headers"), Endianness::Little);

    let mut builder = ImageBuilder::new(Endianness::Big);
    builder.raw(&[0xde, 0xad, 0xbe, 0xef]);
    builder.inode(&InodeSpec::dir(1));
    assert_eq!(detect_endian(&builder.finish()), Endianness::Big);

    let mut builder = ImageBuilder::new(Endianness::Big);
    builder.raw(&[0x85, 0x19]);
    builder.inode(&InodeSpec::dir(1));
    assert_eq!(
        detect_endian(&builder.finish()),
        Endianness::Big,
        "leading little-endian magic bytes must not shortcut detection"
    );

    let mut builder = ImageBuilder::new(Endianness::Big);
    builder.raw(&vec![0u8; (1 << 20) + 16]);
    builder.inode(&InodeSpec::dir(1));
    assert_eq!(
        detect_endian(&builder.finish()),
        Endianness::Little,
        "headers past the 1 MiB probe should not be seen"
    );
}

#[test]
fn ignore_crc_policy_skips_data_crc_checks() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"bad", DT_REG);
    builder.inode(&InodeSpec::file(3, b"data").with_data_crc(0));

    let extraction = run(
        &builder.finish(),
        &ExtractOptions {
            crc_policy: CrcPolicy::Ignore,
            ..ExtractOptions::default()
        },
    );

    assert_eq!(extraction.report.skipped, 0);
    assert_eq!(fs::read(extraction.path("bad")).expect("bad"), b"data");
}

#[test]
fn symlink_target_with_nul_byte_is_skipped() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 4, b"link", common::DT_LNK);
    builder.inode(&InodeSpec::symlink(4, b"target").with_isize(10));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(extraction.report.skipped >= 1);
    assert!(!extraction.path("link").exists());
}

#[test]
fn orphan_duplicating_a_walked_path_is_skipped() {
    let mut builder = base_image(Endianness::Little);
    builder.add_dir(1, b"a", 2);
    builder.add_file(2, b"b", 3, b"walked");
    builder.dirent(99, 1, 6, b"a", common::DT_DIR);
    builder.inode(&InodeSpec::dir(6));
    builder.dirent(6, 1, 7, b"b", DT_REG);
    builder.inode(&InodeSpec::file(7, b"orphan"));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(extraction.report.tree.entries, 2);
    assert_eq!(fs::read(extraction.path("a/b")).expect("a/b"), b"walked");
}

#[test]
fn depth_limit_falls_back_to_orphan_extraction() {
    fn find_named(dir: &std::path::Path, name: &str) -> Option<PathBuf> {
        let mut pending = vec![dir.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir).ok()? {
                let entry = entry.ok()?;
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path);
                } else if entry.file_name() == name {
                    return Some(path);
                }
            }
        }
        None
    }

    let mut builder = base_image(Endianness::Little);
    let mut parent = 1;
    for ino in 2..=262u32 {
        builder.dirent(parent, 1, ino, b"d", common::DT_DIR);
        builder.inode(&InodeSpec::dir(ino));
        parent = ino;
    }
    builder.add_file(parent, b"leaf", 263, b"deep");

    let extraction = run(&builder.finish(), &ExtractOptions::default());
    let leaf = find_named(&extraction.dest, "leaf").expect("leaf extracted via orphan fallback");
    assert_eq!(fs::read(leaf).expect("leaf"), b"deep");
    assert!(extraction.report.tree.warnings > 0);
}

#[cfg(unix)]
#[test]
fn preserve_owner_keeps_setuid_bit() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use jeffers::MetadataOptions;

    let temp = tempfile::tempdir().expect("temp dir");
    let meta = fs::metadata(temp.path()).expect("temp metadata");
    let mut spec = InodeSpec::file(3, b"data");
    spec.mode = 0o104_755;
    spec.uid = u16::try_from(meta.uid()).expect("uid fits");
    spec.gid = u16::try_from(meta.gid()).expect("gid fits");

    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"suid", DT_REG);
    builder.inode(&spec);

    let extraction = run(
        &builder.finish(),
        &ExtractOptions {
            metadata: MetadataOptions {
                owner: true,
                ..MetadataOptions::default()
            },
            ..ExtractOptions::default()
        },
    );

    let mode = fs::metadata(extraction.path("suid"))
        .expect("suid metadata")
        .permissions()
        .mode();
    assert_ne!(mode & 0o4000, 0, "setuid bit lost after chown");
}

#[test]
fn hardlinks_keep_every_name() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"orig", DT_REG);
    builder.dirent(1, 2, 3, b"link", DT_REG);
    builder.inode(&InodeSpec::file(3, b"content"));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(extraction.report.skipped, 0);
    assert_eq!(fs::read(extraction.path("orig")).expect("orig"), b"content");
    assert_eq!(fs::read(extraction.path("link")).expect("link"), b"content");
}

#[test]
fn cross_dir_hardlink_keeps_both_names() {
    let mut builder = base_image(Endianness::Little);
    builder.add_dir(1, b"A", 2);
    builder.add_dir(1, b"B", 3);
    builder.dirent(2, 1, 4, b"f", DT_REG);
    builder.dirent(3, 1, 4, b"g", DT_REG);
    builder.inode(&InodeSpec::file(4, b"content"));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert_eq!(extraction.report.skipped, 0);
    assert_eq!(fs::read(extraction.path("A/f")).expect("A/f"), b"content");
    assert_eq!(fs::read(extraction.path("B/g")).expect("B/g"), b"content");
}

#[test]
fn cross_dir_directory_rename_keeps_children() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 2, b"A", common::DT_DIR);
    builder.inode(&InodeSpec::dir(2));
    builder.add_file(2, b"child", 4, b"data");
    builder.delete(1, b"A", 2);
    builder.dirent(1, 1, 2, b"B", common::DT_DIR);

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(!extraction.path("A").exists());
    assert_eq!(
        fs::read(extraction.path("B/child")).expect("B/child"),
        b"data"
    );
}

#[test]
fn file_under_symlink_is_not_extracted_through_it() {
    let mut builder = base_image(Endianness::Little);
    builder.add_symlink(1, b"link", 2, b"target");
    builder.dirent(2, 1, 3, b"evil", DT_REG);
    builder.inode(&InodeSpec::file(3, b"evil"));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(extraction.report.skipped >= 1);
    assert!(extraction.path("link").symlink_metadata().is_ok());
    assert!(!extraction.path("target").exists());
}

#[cfg(unix)]
#[test]
fn force_replaces_symlink_parent_without_following_it() {
    let mut builder = base_image(Endianness::Little);
    builder.add_dir(1, b"link", 2);
    builder.add_file(2, b"f", 3, b"content");
    let image = builder.finish();

    let index = scan(&image, detect_endian(&image)).expect("scan succeeds");
    let temp = tempfile::tempdir().expect("temp dir");
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).expect("outside dir");
    let dest = temp.path().join("out");
    fs::create_dir(&dest).expect("dest");
    std::os::unix::fs::symlink(&outside, dest.join("link")).expect("link");

    let report = extract(
        &image,
        &index,
        &dest,
        &ExtractOptions {
            force: true,
            ..ExtractOptions::default()
        },
    )
    .expect("extract succeeds");

    assert_eq!(report.skipped, 0);
    assert_eq!(
        fs::read(dest.join("link").join("f")).expect("f"),
        b"content"
    );
    assert_eq!(
        fs::read_dir(&outside).expect("outside").count(),
        0,
        "extraction followed the pre-existing symlink"
    );
}

#[test]
fn unsupported_compression_is_skipped() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"rubin", DT_REG);
    builder.inode(&InodeSpec::compressed(
        3,
        COMPR_RUBINMIPS,
        b"rawdata",
        b"rawdata",
    ));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(extraction.report.skipped >= 1);
    assert!(!extraction.path("rubin").exists());
}

#[test]
fn fifo_and_socket_entries_are_skipped() {
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"pipe", DT_REG);
    builder.inode(&InodeSpec::file(3, b"").with_mode(0o010_644));
    builder.dirent(1, 1, 4, b"sock", DT_REG);
    builder.inode(&InodeSpec::file(4, b"").with_mode(0o140_755));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(extraction.report.skipped >= 2);
    assert!(!extraction.path("pipe").exists());
    assert!(!extraction.path("sock").exists());
}

#[test]
fn truncated_zlib_stream_is_skipped() {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(b"zlib compressed payload")
        .expect("encode");
    let full = encoder.finish().expect("finish");
    let truncated = &full[..full.len() / 2];

    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"zlib", DT_REG);
    builder.inode(&InodeSpec::compressed(
        3,
        COMPR_ZLIB,
        truncated,
        b"zlib compressed payload",
    ));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(extraction.report.skipped >= 1);
    assert!(!extraction.path("zlib").exists());
}

#[test]
fn cross_dir_rename_uses_deletion_dirent() {
    let mut builder = base_image(Endianness::Little);
    builder.add_dir(1, b"A", 2);
    builder.add_dir(1, b"B", 3);
    // Versions are per-parent counters: the name in B can carry a lower
    // version than the one it replaced in A.
    builder.dirent(2, 2, 4, b"old", DT_REG);
    builder.inode(&InodeSpec::file(4, b"content"));
    builder.delete(2, b"old", 3);
    builder.dirent(3, 1, 4, b"new", DT_REG);

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(!extraction.path("A/old").exists());
    assert_eq!(
        fs::read(extraction.path("B/new")).expect("B/new"),
        b"content"
    );
}

#[test]
fn truncated_lzo_and_lzma_streams_are_skipped() {
    let lzo = [
        34, 104, 101, 108, 108, 111, 44, 32, 108, 122, 111, 32, 119, 111, 114, 108, 100, 33, 17, 0,
        0,
    ];

    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"lzo", DT_REG);
    builder.inode(&InodeSpec::compressed(
        3,
        COMPR_LZO,
        &lzo[..8],
        b"hello, lzo world!",
    ));
    builder.dirent(1, 1, 4, b"lzma", DT_REG);
    builder.inode(&InodeSpec::compressed(
        4,
        COMPR_LZMA,
        &LZMA_BLOCK[..10],
        LZMA_TEXT,
    ));

    let extraction = run(&builder.finish(), &ExtractOptions::default());

    assert!(extraction.report.skipped >= 2);
    assert!(!extraction.path("lzo").exists());
    assert!(!extraction.path("lzma").exists());
}

#[cfg(unix)]
#[test]
fn no_preserve_mode_uses_default_creation_mode() {
    use std::os::unix::fs::PermissionsExt;

    use jeffers::MetadataOptions;

    // Whatever the process umask is, a plain creation gets the same mode
    // extraction should produce when mode preservation is off.
    let probe_dir = tempfile::tempdir().expect("probe dir");
    let probe = probe_dir.path().join("probe");
    std::fs::write(&probe, b"").expect("probe file");
    let expected = fs::metadata(&probe)
        .expect("probe metadata")
        .permissions()
        .mode()
        & 0o777;

    let mut builder = base_image(Endianness::Little);
    builder.add_file(1, b"f", 3, b"content");

    let extraction = run(
        &builder.finish(),
        &ExtractOptions {
            metadata: MetadataOptions {
                mode: false,
                ..MetadataOptions::default()
            },
            ..ExtractOptions::default()
        },
    );

    let mode = fs::metadata(extraction.path("f"))
        .expect("f metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, expected);
}

#[cfg(all(unix, target_os = "linux"))]
#[test]
fn failed_chown_is_counted_and_mode_still_applied() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use jeffers::MetadataOptions;

    let status = fs::read_to_string("/proc/self/status").expect("status");
    let uid_line = status
        .lines()
        .find(|line| line.starts_with("Uid:"))
        .expect("Uid line");
    let euid: u32 = uid_line
        .split_whitespace()
        .nth(2)
        .expect("euid field")
        .parse()
        .expect("euid parses");
    if euid == 0 {
        return; // Root can chown to anyone; nothing to fail.
    }

    let mut spec = InodeSpec::file(3, b"content");
    spec.uid = 0;
    spec.gid = 0;
    let mut builder = base_image(Endianness::Little);
    builder.dirent(1, 1, 3, b"f", DT_REG);
    builder.inode(&spec);

    let extraction = run(
        &builder.finish(),
        &ExtractOptions {
            metadata: MetadataOptions {
                owner: true,
                ..MetadataOptions::default()
            },
            ..ExtractOptions::default()
        },
    );

    assert_eq!(fs::read(extraction.path("f")).expect("f"), b"content");
    let meta = fs::metadata(extraction.path("f")).expect("f metadata");
    // Either the chown failed (and was counted) or it unexpectedly succeeded
    // (e.g. CAP_CHOWN in a container), which the uid reflects.
    assert!(
        extraction.report.warnings >= 1 || meta.uid() == 0,
        "chown neither failed nor took effect"
    );
    assert_eq!(
        meta.permissions().mode() & 0o7777,
        0o644,
        "mode not applied after failed chown"
    );
}
