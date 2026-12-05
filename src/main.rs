//! Executable entry point for `jeffers`.

use std::process::ExitCode;

fn main() -> ExitCode {
    jeffers::cli::main()
}
