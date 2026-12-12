//! The daemon's CLI exit contract: a command that fails with [`CliExit`]
//! makes the process exit with its code and print its message, instead of the
//! generic exit code 1.

/// A CLI command's failure with a specific process exit code.
#[derive(Debug)]
pub struct CliExit {
    pub code: i32,
    pub message: String,
}

impl std::fmt::Display for CliExit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for CliExit {}

/// A [`CliExit`] as the `anyhow::Error` a command returns.
pub fn cli_exit(code: i32, message: impl Into<String>) -> anyhow::Error {
    CliExit {
        code,
        message: message.into(),
    }
    .into()
}
