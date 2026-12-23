//! Adapt the original native output descriptors to Tokio without duplicating them.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use tokio::process::{ChildStderr, ChildStdout};

pub(crate) fn install_native_stdout(
    original: Option<File>,
    converted: &mut Option<ChildStdout>,
    uncertain: &mut bool,
) -> io::Result<()> {
    install_native_pipe(original, converted, uncertain, |file| {
        ChildStdout::from_std(std::process::ChildStdout::from(OwnedFd::from(file)))
    })
}

pub(crate) fn install_native_stderr(
    original: Option<File>,
    converted: &mut Option<ChildStderr>,
    uncertain: &mut bool,
) -> io::Result<()> {
    install_native_pipe(original, converted, uncertain, |file| {
        ChildStderr::from_std(std::process::ChildStderr::from(OwnedFd::from(file)))
    })
}

fn install_native_pipe<T>(
    original: Option<File>,
    converted: &mut Option<T>,
    uncertain: &mut bool,
    convert: impl FnOnce(File) -> io::Result<T>,
) -> io::Result<()> {
    if *uncertain {
        return Err(io::Error::other(
            "original native pipe conversion already uncertain",
        ));
    }
    if let Some(file) = original {
        // Tokio consumes the descriptor. Failure or unwind leaves no
        // returned descriptor or checked-close receipt for the original.
        *uncertain = true;
        *converted = Some(convert(file)?);
        *uncertain = false;
    }
    Ok(())
}
