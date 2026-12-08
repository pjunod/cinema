//! The exact copy preparation a refused start asks for, written off the
//! start's path.
//!
//! A copy start with no attested fragment index refuses `vod_index_pending`
//! (or `hevc_configuration_unverified`) and asks the Analysis queue for the
//! exact preparation. That request is a replicated transaction (the request
//! row and the viewer's interest), and on a slow apply it takes about a
//! second. A start that waited for it ran past the serving-authority lease
//! (lab3, 2026-12-08: a ~1.9 s create whose enqueue applied in 0.8-1.2 s).
//! Nothing in the refusal depends on the write: the client falls back either
//! way, and the Analysis worker owns the row once it exists. So the start
//! hands the write to its own task and says what this node knows of it.
//!
//! The write is idempotent per exact generation (the store joins an existing
//! row) and per playback (one viewer interest). One write per key is in
//! flight at a time, so a start retried while the last write is still
//! applying adds nothing. A later start writes again, which renews the
//! viewer's interest, and reports what the previous write found.
use super::*;

/// How many exact keys are remembered. A forgotten key costs only a less
/// informative refusal detail on its next start.
const REMEMBERED_KEYS: usize = 256;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    file_id: i64,
    source_size: i64,
    source_mtime: i64,
    video_identity: String,
    object_version: Option<String>,
    playback_id: Option<String>,
}

enum Entry {
    /// A write for this key is applying now.
    Writing,
    /// What the most recent write found.
    Written {
        outcome: Result<(String, String), String>,
        at: std::time::Instant,
    },
}

/// The exact preparation one refused start asks for.
pub(super) struct IndexPreparation<'a> {
    pub(super) file: &'a MediaFile,
    pub(super) video: CopyVideoOptions,
    /// The source object the preparation is bound to, when the start
    /// established one (an HEVC copy's proof).
    pub(super) object_version: Option<&'a str>,
    pub(super) viewer: Option<&'a crate::state::PlaybackViewerDemand>,
}

#[derive(Default)]
pub(super) struct IndexPreparationRequests {
    entries: Arc<StdMutex<HashMap<Key, Entry>>>,
    /// Holds every write until a test opens it, so a test can show the
    /// start answered without it.
    #[cfg(test)]
    gate: StdMutex<Option<Arc<tokio::sync::Semaphore>>>,
    #[cfg(test)]
    tasks: StdMutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl IndexPreparationRequests {
    /// Ask for the exact preparation of `file` without waiting for the
    /// write, and say what is known of it: the words name the preparation
    /// (`subject`), then whether it was just asked for, is being written,
    /// or what its last write found.
    pub(super) fn request(
        &self,
        store: &Arc<dyn Store>,
        node_id: &str,
        preparation: IndexPreparation<'_>,
        subject: &str,
    ) -> String {
        let IndexPreparation {
            file,
            video,
            object_version,
            viewer,
        } = preparation;
        let key = Key {
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            video_identity: crate::fragindex::identity_for(file, video).argv_fingerprint,
            object_version: object_version.map(str::to_owned),
            playback_id: viewer.map(|viewer| viewer.playback_id.clone()),
        };
        let previous = {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let previous = match entries.get(&key) {
                Some(Entry::Writing) => return format!("{subject} is being requested"),
                Some(Entry::Written { outcome, .. }) => Some(outcome.clone()),
                None => None,
            };
            if previous.is_none() && entries.len() >= REMEMBERED_KEYS {
                let oldest = entries
                    .iter()
                    .filter_map(|(key, entry)| match entry {
                        Entry::Written { at, .. } => Some((key.clone(), *at)),
                        Entry::Writing => None,
                    })
                    .min_by_key(|(_, at)| *at)
                    .map(|(key, _)| key);
                if let Some(oldest) = oldest {
                    entries.remove(&oldest);
                }
            }
            entries.insert(key.clone(), Entry::Writing);
            previous
        };
        let store = Arc::clone(store);
        let entries = Arc::clone(&self.entries);
        let node_id = node_id.to_owned();
        let file = file.clone();
        let viewer = viewer.cloned();
        #[cfg(test)]
        let gate = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let task = tokio::spawn(async move {
            #[cfg(test)]
            let _open = match gate {
                Some(gate) => Some(gate.acquire_owned().await),
                None => None,
            };
            let outcome = crate::state::enqueue_copy_preparation_for_object_with_viewer(
                store.as_ref(),
                &node_id,
                &file,
                video,
                key.object_version.as_deref(),
                viewer.as_ref(),
            )
            .await
            .map(|request| (request.state, request.last_error_code))
            .map_err(|error| error.to_string());
            match &outcome {
                Ok((state, code)) => tracing::debug!(target: "plurxd::vodserve",
                    file_id = file.id, state, code, "exact copy preparation requested"),
                Err(error) => tracing::warn!(target: "plurxd::vodserve",
                    file_id = file.id, %error, "exact copy preparation could not be queued"),
            }
            entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    key,
                    Entry::Written {
                        outcome,
                        at: std::time::Instant::now(),
                    },
                );
        });
        #[cfg(test)]
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(task);
        #[cfg(not(test))]
        drop(task);
        match previous {
            None => format!("{subject} was requested"),
            Some(Ok((state, code))) if code.is_empty() => {
                format!("{subject} was {state} when last requested")
            }
            Some(Ok((state, code))) => {
                format!("{subject} was {state} when last requested: {code}")
            }
            Some(Err(error)) => {
                format!("{subject} could not be queued when last requested: {error}; asked again")
            }
        }
    }

    /// Hold every write from now until [`Self::open_for_test`].
    #[cfg(test)]
    pub(super) fn close_for_test(&self) {
        *self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Arc::new(tokio::sync::Semaphore::new(0)));
    }

    /// Release the held writes and wait for every write asked for so far.
    #[cfg(test)]
    pub(super) async fn open_and_settle_for_test(&self) {
        if let Some(gate) = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            gate.add_permits(tokio::sync::Semaphore::MAX_PERMITS);
        }
        let tasks = std::mem::take(
            &mut *self
                .tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for task in tasks {
            task.await.expect("the preparation write");
        }
    }
}
