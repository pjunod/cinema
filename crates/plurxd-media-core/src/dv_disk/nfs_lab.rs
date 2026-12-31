//! One client of the manual test on real NFS. `scripts/dv-nfs-lab.py` runs this
//! once for every action, on two Linux clients of one server, and checks the
//! films on the server itself in between. Everything here goes through the same
//! code as a worker; nothing is simulated unless it is told to.
use super::publication_tests::Conversion;
use super::recovery_guard_fixture::test_dv_media;
use super::tests::media_file;
use super::*;
use serde_json::{json, Value};
use std::io::BufRead;

fn say(answer: Value) {
    println!("\nLAB {answer}");
}

/// Wait for the script, which lets the other client act meanwhile.
fn ready(answer: Value) {
    say(answer);
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).expect("go on");
    assert!(!line.is_empty(), "the script is gone");
}

fn directory(path: &Path) -> std::fs::File {
    std::fs::File::open(path).expect("directory")
}

/// The film's row, which every client has from the ledger.
fn attach(folder: &Path) -> Conversion {
    let row = folder.join("../row.json");
    let known: Value = serde_json::from_slice(&std::fs::read(&row).expect("row")).expect("JSON");
    let number = |name: &str| known[name].as_i64().expect("number");
    let mut file = media_file(row);
    file.path = folder.join("movie.mkv");
    file.size = number("size");
    file.mtime = number("mtime");
    let (original, replacement) = test_dv_media();
    Conversion::attach(file, number("bytes"), original, replacement)
}

fn outcome(result: Result<PublicationOutcome, String>) -> Value {
    match result {
        Ok(PublicationOutcome::Published(_)) => json!({"published": true}),
        Ok(PublicationOutcome::SafelyRolledBack { reason }) => json!({"rolled_back": reason}),
        Err(error) => json!({"error": error}),
    }
}

/// To the whole process, with its cache in the kernel left as it is.
fn signal_self(signal: i32) {
    unsafe { libc::raise(signal) };
}

/// Stand still, or die, at the asked step of the moves that follow.
fn interrupt(films: &Arc<LinkingFilesystem>, order: &Value, loss: &CancellationToken) {
    let Some(step) = order["step"].as_u64() else {
        return;
    };
    let kill = order["interrupt"] == "kill";
    let (lost, loss) = (order["lost"] == true, loss.clone());
    let then_kill = order["then_kill"].as_u64();
    let again = films.clone();
    films.meanwhile(step as usize, move || {
        say(json!({"at_step": step, "pid": std::process::id()}));
        signal_self(if kill { libc::SIGKILL } else { libc::SIGSTOP });
        if lost {
            loss.cancel();
        }
        if let Some(steps) = then_kill {
            again.meanwhile(steps as usize, move || {
                say(json!({"killed_after": steps}));
                signal_self(libc::SIGKILL);
            });
        }
    });
}

/// `PLURX_DV_LAB` is what to do, as `scripts/dv-nfs-lab.py` writes it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "one client of scripts/dv-nfs-lab.py, which needs a real NFS server and two clients"]
async fn nfs_client() {
    let order = std::env::var("PLURX_DV_LAB").expect("run this with scripts/dv-nfs-lab.py");
    let order: Value = serde_json::from_str(&order).expect("order");
    let folder = PathBuf::from(order["folder"].as_str().expect("folder"));
    let films = if order["simulate"] == true {
        LinkingFilesystem::below(&folder)
    } else {
        LinkingFilesystem::watched(&folder)
    };
    let films = Arc::new(films);
    let _refused = (order["simulate"] == true).then(|| RefusedExclusiveRenames::below(&folder));
    let loss = CancellationToken::new();
    match order["do"].as_str().expect("action") {
        "create" => {
            let (original, replacement) = test_dv_media();
            let created = Conversion::create(
                folder.clone(),
                order["keep"] != false,
                original,
                replacement,
            )
            .await;
            let row = json!({
                "size": created.file.size, "mtime": created.file.mtime, "bytes": created.bytes(),
            });
            std::fs::write(folder.join("../row.json"), row.to_string()).expect("row");
            say(json!({"created": true}));
        }
        "how" => {
            let parent = directory(&folder);
            // A file that is there: for any other, the answer may be that.
            let names = [c"refused", c"not refused"];
            let paths = names.map(|name| folder.join(name.to_str().expect("UTF-8")));
            std::fs::write(&paths[0], b"").expect("empty file");
            let refusal = rename_noreplace_raw(
                parent.as_raw_fd(),
                &names[0].to_owned(),
                parent.as_raw_fd(),
                &names[1].to_owned(),
            );
            let moved = paths[1].exists();
            for path in &paths {
                let _ = std::fs::remove_file(path);
            }
            let moves = how_films_move(&attach(&folder).file, &loss).await;
            say(json!({
                "moved": moved,
                "refusal": refusal.err().and_then(|error| error.raw_os_error()),
                "nfs": link_move::on_nfs(parent.as_raw_fd()).expect("filesystem"),
                "moves": moves.map_or_else(|error| error, |moves| format!("{moves:?}")),
            }));
        }
        "publish" => {
            let film = attach(&folder);
            // As a worker does: where films move by links, nothing deletes an
            // original, whatever was chosen.
            if film.manifest().await.keep_original == Some(false) {
                let moves = how_films_move(&film.file, &loss).await.expect("moves");
                assert_eq!(moves, FilmMoves::ByLinks);
                keep_verified_original(&film.file, &loss)
                    .await
                    .expect("kept");
            }
            interrupt(&films, &order, &loss);
            let result = film.publish_until(&loss).await;
            say(json!({"not_reached": !films.happened(), "result": outcome(result)}));
        }
        // As the worker of the next pass, up to and after its commit.
        "take over" => {
            interrupt(&films, &order, &loss);
            let film = attach(&folder);
            let mut result = film.take_over().await;
            if matches!(result, Ok(PublicationOutcome::Published(_))) {
                if let Err(error) = film.finalize().await {
                    result = Err(error);
                }
            }
            say(json!({"not_reached": !films.happened(), "result": outcome(result)}));
        }
        // As a pass does once the film's rows are gone, on a node that did not
        // convert it.
        "settle" => {
            interrupt(&films, &order, &loss);
            let film = attach(&folder);
            let lost = LostConversion {
                file_id: film.file.id,
                source_path: &film.file.path,
                library_paths: std::slice::from_ref(&folder),
                is_live: false,
                has_guard: false,
                away: None,
            };
            let settled = settle_lost_conversion(&lost, "another node", &loss).await;
            say(json!({
                "not_reached": !films.happened(),
                "settled": settled.is_ok(),
                "why": settled.err().map(|left| left.why),
            }));
        }
        "clean" => {
            interrupt(&films, &order, &loss);
            let film = attach(&folder);
            let done = cleanup_after_commit(&film.file, &loss).await;
            say(json!({
                "scratch": film.paths.directory.exists(),
                "proven": done == Ok(true),
            }));
        }
        // Fill the client's cache with every name, and keep a film open.
        "look" => {
            let film = attach(&folder);
            let look = || {
                let listed = std::fs::read_dir(&folder).expect("library").count();
                let names = [
                    &film.file.path,
                    &film.paths.staged_original,
                    &film.paths.retained_original,
                    &film.paths.replacement,
                ];
                let mut held: Vec<_> = names
                    .iter()
                    .filter_map(|name| std::fs::File::open(name).ok())
                    .collect();
                for prefix in [".plurx-parked-", ".plurx-settled-", ".plurx-move."] {
                    for name in film.in_scratch(prefix) {
                        held.extend(std::fs::File::open(name).ok());
                    }
                }
                (listed, held)
            };
            let (mut listed, mut held) = look();
            if order["hold"] == true {
                ready(json!({"held": held.len()}));
            }
            // The library has another time by now, and the cache none for it.
            if order["again"] == true {
                drop(held);
                (listed, held) = look();
            }
            say(json!({"seen": held.len(), "listed": listed}));
        }
        "names" => {
            let names = link_move::lab::names(directory(&folder).as_raw_fd()).expect("listing");
            say(json!({"names": names}));
        }
        // List again and again, while one file gets one name after another.
        "watch" => {
            let parent = directory(&folder);
            let mut seen: Vec<(String, u64)> = Vec::new();
            let mut listings = 0_u64;
            let list = if order["renew"] == true {
                link_move::lab::names
            } else {
                link_move::lab::names_without_renewal
            };
            let time = Duration::from_millis(order["milliseconds"].as_u64().expect("time"));
            say(json!({"watching": true}));
            let started = std::time::Instant::now();
            while started.elapsed() < time {
                let names = list(parent.as_raw_fd()).expect("listing");
                listings += 1;
                let mut names = names.into_iter().map(|(name, _)| name);
                if let Some(name) = names.find(|name| name.starts_with("tick-")) {
                    match seen.last_mut() {
                        Some((last, times)) if *last == name => {
                            *times += 1;
                            if order["last"] == name.as_str() && *times >= 5 {
                                break;
                            }
                        }
                        _ => seen.push((name, 1)),
                    }
                }
            }
            say(json!({"seen": seen, "listings": listings}));
        }
        // Link by the open film after the other client took away its name.
        "link held" => {
            let parent = directory(&folder);
            let held = OwnedFd::from(directory(&folder.join("held")));
            let (inode, links) = link_move::lab::facts(held.as_raw_fd()).expect("facts");
            ready(json!({"inode": inode, "links": links}));
            let linked = link_move::lab::link_held(
                &held,
                parent.as_raw_fd(),
                &c"held".to_owned(),
                &c"linked".to_owned(),
            );
            say(json!({"linked": linked.map_err(|error| error.to_string())}));
        }
        // The count of links each time that the other client has changed it.
        "count" => {
            let held = directory(&folder.join("held"));
            for _ in 0..order["times"].as_u64().expect("times") {
                let (inode, links) = link_move::lab::facts(held.as_raw_fd()).expect("facts");
                ready(json!({"inode": inode, "links": links}));
            }
            say(json!({"done": true}));
        }
        "record" => {
            let folder = directory(&folder);
            let record = link_move::lab::record(folder.as_raw_fd()).expect("record");
            ready(json!({"written": true}));
            link_move::lab::clear(folder.as_raw_fd(), &record).expect("cleared");
            say(json!({"cleared": true}));
        }
        "records" => {
            let folder = directory(&folder);
            loop {
                let records = link_move::lab::records(folder.as_raw_fd()).expect("records");
                ready(json!({"records": records}));
            }
        }
        action => panic!("unknown action {action}"),
    }
}
