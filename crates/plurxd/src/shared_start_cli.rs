//! `plurxd sharing qualify-start`: run the shared-start qualifier on a
//! running Source node through its admin API and print its lines.
//!
//! The node does the work (`http/shared_start_qualifier.rs`); this starts a
//! run, follows it, and prints one JSON line per title, client and position on
//! standard output as each is recorded, so the output is the gate's record.
//! Exit status: 0 when the run finished with no refusal, 1 when it finished
//! with at least one, 3 when it did not finish (yielded to playback, stopped
//! or failed), 2 for a request the node refused, and 4 for a rig-limited run.
use super::{bounded_cli_response, cli_exit, read_owner_only_token};

const PATH: &str = "/api/v1/analysis/shared-start";

pub(crate) struct QualifyStart {
    pub(crate) server: String,
    pub(crate) token_file: Option<std::path::PathBuf>,
    pub(crate) library: Option<i64>,
    pub(crate) scope: String,
    pub(crate) files: Vec<i64>,
    pub(crate) clients: Vec<String>,
    pub(crate) from_file: Option<i64>,
    pub(crate) positions: Vec<f64>,
}

async fn request(
    command: &QualifyStart,
    token: &str,
    query: Option<&str>,
    body: Option<Vec<u8>>,
    stop: bool,
) -> anyhow::Result<serde_json::Value> {
    let mut url = reqwest::Url::parse(&command.server)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        .ok_or_else(|| cli_exit(2, "--server must be an absolute http(s) origin"))?;
    url.set_path(if stop {
        "/api/v1/analysis/shared-start/stop"
    } else {
        PATH
    });
    url.set_query(query);
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| cli_exit(2, "could not initialize the HTTP client"))?;
    let body_is_start = body.is_some();
    let mut request = match body {
        Some(body) => client
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body),
        None if stop => client.post(url),
        None => client.get(url),
    };
    request = request.bearer_auth(token);
    let response = request
        .send()
        .await
        .map_err(|_| cli_exit(3, "the server is unreachable"))?;
    let status = response.status();
    if status == reqwest::StatusCode::CONFLICT {
        return Err(if body_is_start {
            cli_exit(
                2,
                "a shared-start qualification is already running on this node",
            )
        } else {
            cli_exit(
                3,
                "the qualification run changed before all results were read",
            )
        });
    }
    if !status.is_success() {
        return Err(cli_exit(
            2,
            format!("the node refused the request with HTTP {status}"),
        ));
    }
    let body = bounded_cli_response(response, 64 * 1024 * 1024).await?;
    serde_json::from_slice(&body)
        .map_err(|_| cli_exit(3, "the node returned an invalid or incompatible response"))
}

pub(crate) async fn qualify_start(command: QualifyStart) -> anyhow::Result<()> {
    let token = match (
        command.token_file.as_deref(),
        std::env::var("PLURX_ADMIN_TOKEN"),
    ) {
        (None, Ok(value)) => {
            let token = value.trim();
            if token.is_empty() || token.len() > 16 * 1024 || token.chars().any(char::is_whitespace)
            {
                return Err(cli_exit(
                    2,
                    "PLURX_ADMIN_TOKEN must contain one valid bearer token",
                ));
            }
            token.to_owned()
        }
        (None, Err(std::env::VarError::NotPresent)) => {
            return Err(cli_exit(
                2,
                "set PLURX_ADMIN_TOKEN or supply an owner-only token file",
            ));
        }
        (None, Err(std::env::VarError::NotUnicode(_))) => {
            return Err(cli_exit(
                2,
                "PLURX_ADMIN_TOKEN must contain one valid bearer token",
            ));
        }
        (Some(path), _) => read_owner_only_token(Some(path))?,
    };
    let start = serde_json::json!({
        "library_id": command.library,
        "scope": command.scope,
        "file_ids": command.files,
        "clients": command.clients,
        "from_file_id": command.from_file,
        "positions": command.positions,
    });
    let mut snapshot = request(
        &command,
        &token,
        None,
        Some(start.to_string().into_bytes()),
        false,
    )
    .await?;
    let run_id = snapshot["run_id"]
        .as_str()
        .and_then(|value| uuid::Uuid::parse_str(value).ok())
        .ok_or_else(|| cli_exit(3, "the node did not identify the qualification run"))?;
    let run_id = run_id.to_string();
    let mut cursor = 0_u64;
    let mut refused = 0_u64;
    let mut stop_sent = false;
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);
    loop {
        if snapshot["run_id"].as_str() != Some(run_id.as_str()) {
            return Err(cli_exit(
                3,
                "the qualification run changed before all results were read",
            ));
        }
        for line in snapshot["lines"].as_array().into_iter().flatten() {
            if line["verdict"] == "refused" {
                refused += 1;
            }
            println!("{line}");
        }
        cursor = snapshot["next"].as_u64().unwrap_or(cursor);
        if snapshot["state"] != "running" {
            break;
        }
        // The operator's own follow of a run on the node; nothing in
        // playback waits on it.
        tokio::select! {
            signal = &mut interrupt, if !stop_sent => {
                signal.map_err(|_| cli_exit(3, "could not listen for Ctrl-C"))?;
                request(&command, &token, Some(&format!("run_id={run_id}")), None, true).await?;
                stop_sent = true;
            }
            () = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
        }
        snapshot = request(
            &command,
            &token,
            Some(&format!("run_id={run_id}&after={cursor}")),
            None,
            false,
        )
        .await?;
    }
    let state = snapshot["state"].as_str().unwrap_or("unknown");
    let done = snapshot["files_done"].as_u64().unwrap_or(0);
    let total = snapshot["files_total"].as_u64().unwrap_or(0);
    eprintln!("shared-start qualification {state}: {done} of {total} files, {refused} refused");
    match state {
        "finished" if total == 0 || done != total => Err(cli_exit(
            3,
            "the qualification finished without complete file coverage",
        )),
        "finished" if refused == 0 => Ok(()),
        "finished" => Err(cli_exit(
            1,
            format!("{refused} shared starts would be refused"),
        )),
        _ => Err(cli_exit(
            if state == "rig_limited" { 4 } else { 3 },
            match snapshot["next_file_id"].as_i64() {
                Some(next) => format!(
                    "the run did not finish ({state}); start it again with --from-file {next}"
                ),
                None => format!("the run did not finish ({state})"),
            },
        )),
    }
}
