//! End-to-end extraction tests against synthetic JFFS2 images.

mod common;

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use jeffers::compression::{COMPR_LZO, COMPR_RTIME, COMPR_ZLIB};
use jeffers::structures::Endianness;
use jeffers::{ExtractOptions, ExtractReport, detect_endian, extract, scan};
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

    let strict = run(
        &image,
        &ExtractOptions {
            strict_crc: true,
            ..ExtractOptions::default()
        },
    );
    assert!(strict.report.skipped >= 1);
    assert!(!strict.path("bad").exists());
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
