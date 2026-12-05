# jeffers

A cross-platform JFFS2 filesystem extraction tool written in Rust. It is a
reimplementation of [jefferson](https://github.com/onekey-sec/jefferson) aimed
at compatible output with stricter validation of malformed images.

## Features

- Little-endian and big-endian images with auto-detection
- zlib, rtime, LZMA, LZMA_NO_SIZE, and LZO decompression
- Files, directories, symlinks, and device nodes
- CRC checking for headers and node payloads
- Duplicate inode and deleted-entry handling
- Path-traversal rejection; extracted symlinks are never followed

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

`--max-file-size` bounds reconstructed files and in-memory buffers;
`--max-extent-size` bounds per-node decompression independently of file size.
Both accept `0` to disable the limit.

## Differences from Jefferson

For well-formed images, `jeffers` extracts the same files, directories,
symlinks, and device nodes as Jefferson. Dirents are resolved with
"newest version wins" per `(parent, name)` and per inode, so a rename leaves
no stale copy, and deletion dirents are honored. Dirents whose parent chain
never reaches the root are extracted at their longest known relative path.

The differences below are intentional:

| Area | Jefferson | `jeffers` |
| --- | --- | --- |
| `--force` | Only bypasses the "destination exists" check; existing entries are kept. | Existing files, symlinks, and device nodes at extraction targets are replaced. |
| Symlink/device versions | Oldest inode version's payload. | Newest inode version's payload. |
| Timestamps and directory modes | Not restored; only regular-file modes are changed. | Restored by default (`--no-preserve-times`, `--no-preserve-mode` to disable). |
| Console output | `dumping fs to …`, inode count then dirent count, then `writing S_IS…`. | `endianness:` line, dirent count first, final summary; `-v` maps to log levels. |
| CRC checks | Only header CRCs gate node acceptance; data CRC is checked but not fatal. | Node, name, and data CRCs checked; `--strict-crc` fails; `--ignore-crc` skips non-header checks. |
| Unsupported compression | Writes raw compressed bytes as file content. | Skips the entry with a warning. |
| Unknown node types | Silently ignored; its `Unknown node type` branch is unreachable. | Counted silently. |
| Byte order | First two bytes, then big-endian. | Probes up to 1 MiB of node headers. |
| Non-UTF-8 names | Decode error. | Preserved on Unix; sanitized on Windows. |
| Extra flags | — | `--endian`, `--strict-crc`, `--ignore-crc`, `--list`, `--dry-run`, `--name-policy`, `--max-file-size`, `--max-extent-size`, `--preserve-owner`. |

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
