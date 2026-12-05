# jeffers

A fast, safe, cross-platform JFFS2 filesystem extraction tool, written in Rust.

`jeffers` is a reimplementation of [jefferson](https://github.com/onekey-sec/jefferson) in Rust. It aims for compatible extraction results while adding stricter validation of malformed images. A few behaviours are deliberately different; see [Differences from Jefferson](#differences-from-jefferson).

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
    --strict-crc          fail on node or payload CRC mismatches
    --ignore-crc          skip node and payload CRC checks
    --max-file-size <N>   max reconstructed file size [default: 1 GiB]
    --max-extent-size <N> max decompressed size of one inode extent [default: 64 MiB]
    --list                list entries without extracting
    --dry-run             scan and report without writing files
    --no-preserve-mode    do not restore Unix mode bits
    --no-preserve-times   do not restore timestamps
    --preserve-owner      attempt to restore owner and group IDs
    --name-policy <MODE>  sanitize, skip, or error on invalid names
```

`--max-file-size` bounds reconstructed files and in-memory buffers, while
`--max-extent-size` bounds per-node decompression independently of the file
size. Both accept `0` to disable the limit.

## Differences from Jefferson

`jeffers` reproduces Jefferson's on-disk parsing and extracts the same files,
directories, symlinks and device nodes for well-formed images. The following
behaviours are intentional differences, not bugs:

| Area | Jefferson | `jeffers` |
| --- | --- | --- |
| `--force` | Only bypasses the "destination exists" check; existing entries under the destination are kept. | Existing files, symlinks and device nodes at extraction targets are removed and replaced. |
| Symlink/device versions | Uses the oldest inode version's payload. | Uses the newest inode version's payload. |
| Timestamps and directory modes | Not restored; only regular-file modes are changed. | Restored by default (`--no-preserve-times`, `--no-preserve-mode` to disable). |
| Console output | `dumping fs to …`, inode count then dirent count, then `writing S_IS…` lines. | Adds an `endianness:` line, prints dirent count first and a final summary; `-v` levels map to log levels rather than per-node dumps. |
| CRC checks | Only header CRCs are enforced; data CRC is computed over compressed bytes. | Node, name and data CRCs are checked (warnings by default, `--strict-crc` to fail); data CRC is computed over decompressed bytes as specified by JFFS2. |
| Unsupported compression | Writes the raw compressed bytes as file content. | Skips the entry with a warning. |
| Unknown node types | Silently ignores summary/xattr/xref and unrecognised node types; its `Unknown node type` branch is unreachable. | Counts them silently. |
| Byte order | Uses the first two bytes, then assumes big-endian. | Falls back to probing up to 1 MiB of node headers. |
| Non-UTF-8 names | Aborts with a decode error. | Preserved on Unix; sanitized on Windows. |
| Extra flags | — | `--endian`, `--strict-crc`, `--ignore-crc`, `--list`, `--dry-run`, `--name-policy`, `--max-file-size`, `--max-extent-size`, `--preserve-owner`. |

Dirent resolution follows Jefferson's per-inode "newest version wins" rule, so
a rename does not leave its old name behind as a stale file. As an addition,
dirents whose parent chain never reaches the root are extracted at their
longest known relative path instead of being discarded.

## Platform support

| Feature | Linux | macOS | Windows |
| --- | --- | --- | --- |
| Files and directories | yes | yes | yes |
| Symlinks | yes | yes | attempted, skipped with a warning if unsupported |
| Unix permissions | yes | yes | read-only mapping where possible |
| Timestamps | yes | yes | yes |
| Device nodes | via `mknodat` | skipped | skipped |
| FIFOs and sockets | skipped | skipped | skipped |
| Non-UTF-8 names | preserved | preserved | sanitized |

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## License

MIT. See [LICENSE](LICENSE).

`jeffers` is a derivative work of Jefferson, which is also MIT licensed. The original copyright notice is preserved in the license file.
