//! Command-line compatibility tests.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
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

    Command::cargo_bin("jeffers")
        .expect("binary")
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

    Command::cargo_bin("jeffers")
        .expect("binary")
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

    Command::cargo_bin("jeffers")
        .expect("binary")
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

        Command::cargo_bin("jeffers")
            .expect("binary")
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

    Command::cargo_bin("jeffers")
        .expect("binary")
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

    Command::cargo_bin("jeffers")
        .expect("binary")
        .arg("-d")
        .arg(&dest)
        .arg(&image)
        .assert()
        .code(255)
        .stdout(predicate::str::contains("Destination path already exists!"));

    Command::cargo_bin("jeffers")
        .expect("binary")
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
