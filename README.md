# jeffers

A fast, safe, cross-platform JFFS2 filesystem extraction tool, written in Rust.

`jeffers` is a reimplementation of [jefferson](https://github.com/onekey-sec/jefferson) with a focus on correctness, safety, and predictable behavior on untrusted firmware images.

## Status

Early development. The v0.1 release targets feature parity with upstream Jefferson:

- little-endian and big-endian images with auto-detection
- zlib, rtime, LZMA, LZMA_NO_SIZE, and LZO decompression
- extraction of files, directories, symlinks, and device nodes
- CRC checking for headers and node payloads
- duplicate inode and deleted-entry handling
- safe path handling that rejects traversal and never follows extracted symlinks

## Installation

```sh
cargo install --path .
```

Or build from a checkout:

```sh
cargo build --release
./target/release/jeffers filesystem.img -d outdir
```

## Usage

```sh
jeffers filesystem.img -d outdir
```

The CLI is intentionally compatible with Jefferson:

```text
-d, --dest <DIR>          output directory [default: jffs2-root]
-f, --force               overwrite existing outputs
-v, --verbose...          increase verbosity
-q, --quiet               suppress non-error output
    --endian <MODE>       auto, little, or big
    --strict-crc          fail on CRC mismatches
    --ignore-crc          skip non-header CRC checks
    --max-file-size <N>   max reconstructed file size [default: 1 GiB]
    --max-extent-size <N> max decompressed size of one inode extent [default: 64 MiB]
    --list                list entries without extracting
    --dry-run             scan and report without writing files
```

`--max-file-size` bounds reconstructed files and in-memory buffers, while
`--max-extent-size` bounds per-node decompression independently of the file
size. Both accept `0` to disable the limit.

## Platform support

| Feature | Linux/macOS | Windows |
| --- | --- | --- |
| Files and directories | yes | yes |
| Symlinks | yes | attempted, skipped with a warning if unsupported |
| Unix permissions | yes | read-only mapping where possible |
| Timestamps | yes | yes |
| Device nodes | via `mknodat` | skipped |
| FIFOs and sockets | skipped | skipped |
| Non-UTF-8 names | preserved | sanitized |

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## License

MIT. See [LICENSE](LICENSE).

`jeffers` is a derivative work of Jefferson, which is also MIT licensed. The original copyright notice is preserved in the license file.
