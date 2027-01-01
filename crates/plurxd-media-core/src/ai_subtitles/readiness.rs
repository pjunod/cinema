//! Per-node readiness for the AI subtitles settings page.
//!
//! Each node decides for itself what the saved settings need and reports it
//! in its subtitle worker observation ([`crate::subtitle_models::self_install`]).
//! This module only folds those cluster-wide observations into one state per
//! node: `ready`, `downloading`, `failed` (with a reason), `unsupported`, or
//! `unknown` when the node's observation is unavailable or predates
//! self-install.
//!
//! A learner has no state here: it never runs AI subtitle work, so it is not a
//! server that could become ready. Its worker still reports what the settings
//! need, usually as `waiting_for_worker`, which on a voter is a passing wait.
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

fn rank(state: &str) -> u8 {
    match state {
        "unsupported" => 3,
        "failed" => 2,
        "downloading" => 1,
        _ => 0,
    }
}

/// The roster names a node whether or not it answered. A node the roster cannot
/// name goes by the name it reported for itself.
fn label<'a>(row: &'a Value, hostnames: Option<&'a BTreeMap<String, String>>) -> &'a str {
    let node_id = row["node_id"].as_str().unwrap_or("Unavailable worker");
    let Some(hostnames) = hostnames else {
        return node_id;
    };
    hostnames
        .get(node_id)
        .map(String::as_str)
        .or_else(|| row["label"].as_str())
        .unwrap_or(node_id)
}

fn node(row: &Value, hostnames: Option<&BTreeMap<String, String>>) -> Value {
    let label = label(row, hostnames);
    let base = |state: &str, reason: Option<&str>, tested: Option<i64>| {
        json!({"node_id":row["node_id"],"label":label,"cores":row["cores"].as_u64(),"gpu":null,
            "state":state,"reason":reason,"tested_at_ms":tested})
    };
    if row["observed_at_ms"].is_null() {
        return base("unknown", Some("worker_observation_unavailable"), None);
    }
    let Some(requirements) = row["requirements"].as_array() else {
        return base("unknown", Some("readiness_unreported"), None);
    };
    let tested = requirements
        .iter()
        .filter_map(|requirement| requirement["tested_at_ms"].as_i64())
        .max();
    let worst = requirements
        .iter()
        .max_by_key(|requirement| rank(requirement["state"].as_str().unwrap_or("")));
    match worst {
        None => base("ready", None, None),
        Some(requirement) => {
            let state = requirement["state"].as_str().unwrap_or("unknown");
            base(
                state,
                if state == "ready" {
                    None
                } else {
                    requirement["reason"].as_str()
                },
                tested,
            )
        }
    }
}

/// `{nodes:[{node_id,label,cores,gpu,state,reason,tested_at_ms}], summary}`
/// from worker observation rows ([`crate::subtitle_translation_app::models::workers_public`]).
///
/// `hostnames` is the roster's machine names by node id, or `None` for a reader
/// who may not see machine names; each `label` is then the node id.
///
/// `learners` are the ids of the rows whose node is a learner; they are left
/// out of both `nodes` and `summary`.
pub fn build(
    rows: &[Value],
    learners: &BTreeSet<String>,
    hostnames: Option<&BTreeMap<String, String>>,
) -> Value {
    let nodes = rows
        .iter()
        .filter(|row| {
            row["node_id"]
                .as_str()
                .is_none_or(|node_id| !learners.contains(node_id))
        })
        .map(|row| node(row, hostnames))
        .collect::<Vec<_>>();
    let count = |state: &str| nodes.iter().filter(|node| node["state"] == state).count();
    json!({
        "nodes": nodes,
        "summary": {
            "nodes": nodes.len(),
            "ready": count("ready"),
            "downloading": count("downloading"),
            "failed": count("failed"),
            "unsupported": count("unsupported"),
            "unknown": count("unknown"),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_folds_each_nodes_requirements_into_one_state() {
        let rows = vec![
            json!({"node_id":"a","label":"Node A","observed_at_ms":1,"cores":8,
                "requirements":[
                    {"model_id":"small","state":"ready","reason":null,"tested_at_ms":100},
                    {"model_id":"opus-mt-mul-en","state":"ready","reason":null,"tested_at_ms":200}]}),
            json!({"node_id":"b","label":"Node B","observed_at_ms":1,"cores":4,
                "requirements":[
                    {"model_id":"small","state":"downloading","reason":"installing","tested_at_ms":null}]}),
            json!({"node_id":"c","label":"Node C","observed_at_ms":1,"cores":4,
                "requirements":[
                    {"model_id":"small","state":"failed","reason":"model_download_failed","retry_at_ms":9},
                    {"model_id":"opus-mt-mul-en","state":"ready","reason":null,"tested_at_ms":50}]}),
            json!({"node_id":"d","label":"Node D","observed_at_ms":1,"cores":2,
                "requirements":[
                    {"model_id":"small","state":"unsupported","reason":"insufficient_memory"}]}),
            json!({"node_id":"e","label":"Unavailable worker","observed_at_ms":null}),
            json!({"node_id":"f","label":"Old peer","observed_at_ms":1,"cores":2}),
            json!({"node_id":"g","label":"Nothing needed","observed_at_ms":1,"requirements":[]}),
        ];
        let readiness = build(&rows, &BTreeSet::new(), Some(&BTreeMap::new()));
        let nodes = readiness["nodes"].as_array().expect("nodes");
        assert_eq!(nodes.len(), 7);
        for node in nodes {
            let mut keys = node
                .as_object()
                .expect("node object")
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            keys.sort();
            assert_eq!(
                keys,
                [
                    "cores",
                    "gpu",
                    "label",
                    "node_id",
                    "reason",
                    "state",
                    "tested_at_ms"
                ]
            );
            assert!(node["gpu"].is_null());
        }
        assert_eq!(
            nodes[0],
            json!({"node_id":"a","label":"Node A","cores":8,"gpu":null,"state":"ready","reason":null,"tested_at_ms":200})
        );
        assert_eq!(nodes[1]["state"], "downloading");
        assert_eq!(nodes[1]["reason"], "installing");
        assert_eq!(nodes[2]["state"], "failed");
        assert_eq!(nodes[2]["reason"], "model_download_failed");
        assert_eq!(nodes[2]["tested_at_ms"], 50);
        assert_eq!(nodes[3]["state"], "unsupported");
        assert_eq!(nodes[3]["reason"], "insufficient_memory");
        assert_eq!(nodes[4]["state"], "unknown");
        assert_eq!(nodes[4]["reason"], "worker_observation_unavailable");
        assert!(nodes[4]["cores"].is_null());
        assert_eq!(nodes[5]["state"], "unknown");
        assert_eq!(nodes[5]["reason"], "readiness_unreported");
        assert_eq!(nodes[6]["state"], "ready");
        assert_eq!(
            readiness["summary"],
            json!({"nodes":7,"ready":2,"downloading":1,"failed":1,"unsupported":1,"unknown":2})
        );
    }

    /// Settings listed every server as "plurx", and one that did not answer as
    /// "Unavailable worker".
    #[test]
    fn servers_are_named_by_the_roster_and_only_for_a_reader_who_may_see_names() {
        let rows = vec![
            json!({"node_id":"a","label":"plurx","observed_at_ms":1,"requirements":[]}),
            json!({"node_id":"b","label":"Unavailable worker","observed_at_ms":null}),
            json!({"node_id":"c","label":"lab3","observed_at_ms":1,"requirements":[]}),
        ];
        let labels = |hostnames: Option<&BTreeMap<String, String>>| {
            build(&rows, &BTreeSet::new(), hostnames)["nodes"]
                .as_array()
                .expect("nodes")
                .iter()
                .map(|node| node["label"].as_str().expect("label").to_owned())
                .collect::<Vec<_>>()
        };
        let roster = BTreeMap::from([
            ("a".to_owned(), "lab1".to_owned()),
            ("b".to_owned(), "lab2".to_owned()),
        ]);
        assert_eq!(labels(Some(&roster)), ["lab1", "lab2", "lab3"]);
        assert_eq!(labels(None), ["a", "b", "c"]);
    }

    /// Settings said "Ready on 3 of 4 servers" for good: the fourth was a
    /// learner, which never runs AI subtitle work and never installs a model.
    /// A voter that reports the same wait, or no answer at all, still counts.
    #[test]
    fn a_learner_is_not_a_server_waiting_to_become_ready() {
        let waiting = |node_id: &str| {
            json!({"node_id":node_id,"observed_at_ms":1,"requirements":[
                {"model_id":"small","state":"downloading","reason":"waiting_for_worker"}]})
        };
        let rows = vec![
            json!({"node_id":"voter","observed_at_ms":1,"requirements":[
                {"model_id":"small","state":"ready","reason":null,"tested_at_ms":1}]}),
            waiting("learner"),
            json!({"node_id":"silent-learner","observed_at_ms":null}),
            waiting("paused-voter"),
            json!({"node_id":"silent-voter","observed_at_ms":null}),
        ];
        let learners = BTreeSet::from(["learner".to_owned(), "silent-learner".to_owned()]);
        let readiness = build(&rows, &learners, None);
        let states = readiness["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .map(|node| (node["node_id"].as_str(), node["state"].as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            states,
            [
                (Some("voter"), Some("ready")),
                (Some("paused-voter"), Some("downloading")),
                (Some("silent-voter"), Some("unknown")),
            ]
        );
        assert_eq!(
            readiness["summary"],
            json!({"nodes":3,"ready":1,"downloading":1,"failed":0,"unsupported":0,"unknown":1})
        );
    }
}
