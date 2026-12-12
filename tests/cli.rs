//! Command-line compatibility tests.
#![cfg(feature = "cli")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use jeffers::structures::Endianness;
use predicates::prelude::*;
use tempfile::tempdir;

use common::{ImageBuilder, InodeSpec};

fn sample_image() -> Vec<u8> {
    let mut builder = ImageBuilder::new(Endianness::Little);
    builder.inode(&InodeSpec::dir(1));
    builder.add_dir(1, b"sub", 2);
    builder.add_file(1, b"hello.txt", 3, b"hello world");
    builder.add_file(2, b"nested.bin", 4, b"nested");
    builder.finish()
}

fn write_image(dir: &Path) -> PathBuf {
    let path = dir.join("image.jffs2");
    fs::write(&path, sample_image()).expect("write image");
    path
}

#[test]
fn extracts_a_filesystem() {
    let temp = tempdir().expect("temp dir");
    let image = write_image(temp.path());
    let dest = temp.path().join("out");

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("-d")
        .arg(&dest)
        .arg(&image)
        .assert()
        .success();

    assert_eq!(
        fs::read(dest.join("hello.txt")).expect("hello.txt"),
        b"hello world"
    );
    assert_eq!(
        fs::read(dest.join("sub").join("nested.bin")).expect("nested.bin"),
        b"nested"
    );
}

#[test]
fn lists_entries_without_extracting() {
    let temp = tempdir().expect("temp dir");
    let image = write_image(temp.path());
    let dest = temp.path().join("out");

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("--list")
        .arg("-d")
        .arg(&dest)
        .arg(&image)
        .assert()
        .success()
        .stdout(
            predicate::str::contains("hello.txt").and(predicate::str::contains("sub/nested.bin")),
        );

    assert!(!dest.exists(), "--list created the destination");
}

#[test]
fn dry_run_does_not_write_files() {
    let temp = tempdir().expect("temp dir");
    let image = write_image(temp.path());
    let dest = temp.path().join("out");

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("--dry-run")
        .arg("-d")
        .arg(&dest)
        .arg(&image)
        .assert()
        .success();

    assert!(!dest.exists(), "--dry-run created the destination");
}

#[test]
fn prints_jefferson_endianness_symbols() {
    let temp = tempdir().expect("temp dir");

    for (index, (endian, symbol)) in [(Endianness::Little, "<"), (Endianness::Big, ">")]
        .into_iter()
        .enumerate()
    {
        let mut builder = ImageBuilder::new(endian);
        builder.inode(&InodeSpec::dir(1));
        builder.add_file(1, b"file", 3, b"data");

        let image = temp.path().join(format!("image-{index}.jffs2"));
        fs::write(&image, builder.finish()).expect("write image");

        assert_cmd::cargo_bin_cmd!("jeffers")
            .arg("--dry-run")
            .arg("-d")
            .arg(temp.path().join("out"))
            .arg(&image)
            .assert()
            .success()
            .stdout(predicate::str::contains(format!("endianness: {symbol}")));
    }
}

#[test]
fn empty_image_exits_255() {
    let temp = tempdir().expect("temp dir");
    let image = temp.path().join("empty.jffs2");
    fs::write(&image, b"").expect("write empty image");

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("-d")
        .arg(temp.path().join("out"))
        .arg(&image)
        .assert()
        .code(255)
        .stderr(predicate::str::contains("image is empty"));
}

#[test]
fn existing_destination_requires_force() {
    let temp = tempdir().expect("temp dir");
    let image = write_image(temp.path());
    let dest = temp.path().join("out");
    fs::create_dir(&dest).expect("dest");

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("-d")
        .arg(&dest)
        .arg(&image)
        .assert()
        .code(255)
        .stdout(predicate::str::contains("Destination path already exists!"));

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("--force")
        .arg("-d")
        .arg(&dest)
        .arg(&image)
        .assert()
        .success();

    assert_eq!(
        fs::read(dest.join("hello.txt")).expect("hello.txt"),
        b"hello world"
    );
}

#[test]
fn strict_and_ignore_crc_conflict() {
    let temp = tempdir().expect("temp dir");
    let image = write_image(temp.path());

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("--strict-crc")
        .arg("--ignore-crc")
        .arg("-d")
        .arg(temp.path().join("out"))
        .arg(&image)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn ignore_crc_extracts_files_with_bad_data_crc() {
    let temp = tempdir().expect("temp dir");
    let mut builder = ImageBuilder::new(Endianness::Little);
    builder.inode(&InodeSpec::dir(1));
    builder.dirent(1, 1, 3, b"bad", common::DT_REG);
    builder.inode(&InodeSpec::file(3, b"data").with_data_crc(0));
    let image = temp.path().join("bad-data.jffs2");
    fs::write(&image, builder.finish()).expect("write image");
    let dest = temp.path().join("out");

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("--ignore-crc")
        .arg("-d")
        .arg(&dest)
        .arg(&image)
        .assert()
        .success();

    assert_eq!(fs::read(dest.join("bad")).expect("bad"), b"data");
}

#[test]
fn max_file_size_skips_oversized_files() {
    let temp = tempdir().expect("temp dir");
    let image = write_image(temp.path());
    let dest = temp.path().join("out");

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("--max-file-size")
        .arg("5")
        .arg("-d")
        .arg(&dest)
        .arg(&image)
        .assert()
        .success()
        .stdout(predicate::str::contains("skipped 2"));

    assert!(!dest.join("hello.txt").exists());
}

#[test]
fn name_policy_skip_skips_unsafe_names() {
    let temp = tempdir().expect("temp dir");
    let mut builder = ImageBuilder::new(Endianness::Little);
    builder.inode(&InodeSpec::dir(1));
    builder.dirent(1, 1, 3, b"..", common::DT_REG);
    builder.inode(&InodeSpec::file(3, b"evil"));
    let image = temp.path().join("unsafe.jffs2");
    fs::write(&image, builder.finish()).expect("write image");
    let dest = temp.path().join("out");

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("--name-policy")
        .arg("skip")
        .arg("-d")
        .arg(&dest)
        .arg(&image)
        .assert()
        .success();

    assert_eq!(fs::read_dir(&dest).expect("dest").count(), 0);
}

#[test]
fn scan_corruption_is_reported() {
    let temp = tempdir().expect("temp dir");
    let mut builder = ImageBuilder::new(Endianness::Little);
    builder.inode(&InodeSpec::dir(1));
    builder.raw_header(jeffers::node::NODETYPE_INODE, 12, true);
    builder.add_file(1, b"file", 3, b"data");
    let image = temp.path().join("corrupt-header.jffs2");
    fs::write(&image, builder.finish()).expect("write image");

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("-d")
        .arg(temp.path().join("out"))
        .arg(&image)
        .assert()
        .success()
        .stdout(predicate::str::contains("scan warnings:"))
        .stdout(predicate::str::contains("header CRC failures"));
}

#[test]
fn force_does_not_delete_existing_directories() {
    let temp = tempdir().expect("temp dir");
    let image = write_image(temp.path());
    let dest = temp.path().join("out");
    fs::create_dir_all(dest.join("hello.txt")).expect("hello.txt dir");
    fs::write(dest.join("hello.txt").join("precious.txt"), b"keep me").expect("precious");

    assert_cmd::cargo_bin_cmd!("jeffers")
        .arg("--force")
        .arg("-d")
        .arg(&dest)
        .arg(&image)
        .assert()
        .success()
        .stdout(predicate::str::contains("skipped 1"));

    assert_eq!(
        fs::read(dest.join("hello.txt").join("precious.txt")).expect("precious"),
        b"keep me"
    );
}
