//! Which Tailscale carries this server's sharing: Cinema's own node, or the
//! host's. Decided from this server's files alone, before any sharing socket
//! can be opened, and saved so that a later start never decides differently.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Route {
    /// The host's Tailscale: every direct install made before the built-in
    /// node existed, until its owner switches.
    #[default]
    Host,
    OwnNode,
    /// The saved choice could not be read. Nothing is dialled.
    Unresolved,
}
/// The saved choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Saved {
    route: SavedRoute,
    /// Switched from the host's Tailscale, whose published address stays
    /// beside the new one until the owner retires it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) from_host: bool,
    /// Switched, but Cinema's own node has not been ready yet: the host's
    /// Tailscale still carries sharing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) joining: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SavedRoute {
    #[default]
    Host,
    OwnNode,
}
impl Saved {
    pub(crate) const HOST: Self = Self {
        route: SavedRoute::Host,
        from_host: false,
        joining: false,
    };
    /// Cinema's own node from the first start.
    pub(crate) const OWN: Self = Self {
        route: SavedRoute::OwnNode,
        from_host: false,
        joining: false,
    };
    /// Cinema's own node in place of the host's Tailscale.
    pub(crate) const SWITCHED: Self = Self {
        route: SavedRoute::OwnNode,
        from_host: true,
        joining: true,
    };
    /// The same choice once Cinema's own node carries sharing.
    pub(crate) fn joined(self) -> Self {
        Self {
            joining: false,
            ..self
        }
    }
    pub(crate) fn route(self) -> Route {
        match self.route {
            SavedRoute::Host => Route::Host,
            SavedRoute::OwnNode => Route::OwnNode,
        }
    }
}

fn path(data: &Path) -> PathBuf {
    data.join("sharing-route.json")
}
pub(crate) fn save(data: &Path, saved: Saved) -> std::io::Result<()> {
    crate::sharing_host::write_json(&path(data), &saved)
}
fn unused(data: &Path) -> PathBuf {
    data.join("sharing-node/unused")
}
/// Mark Cinema's own node as kept but not in use, after a switch back to the
/// host's Tailscale. Its state stays until the owner removes the device, and
/// without the mark that state would select the node if the saved choice
/// were lost.
pub(crate) fn set_node_unused(data: &Path, unused_now: bool) -> std::io::Result<()> {
    let mark = unused(data);
    if !unused_now {
        return match std::fs::remove_file(&mark) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    match std::fs::write(&mark, b"") {
        // No node directory: there is no state to mistake either.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
/// Whether something exists at `path`; an unreadable answer is an error, not
/// an absence.
fn present(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
/// What this server is.
#[derive(Clone, Copy)]
pub(crate) struct Install {
    /// A container cannot use its host's Tailscale.
    pub container: bool,
    /// Cinema was installed with its own Tailscale programs.
    pub bundled: bool,
    /// The configuration names a sharing address or network interface, which
    /// only the host's Tailscale can honour.
    pub configured: bool,
}
/// The first rule that matches. `Err` means the files could not be read.
pub(crate) fn resolve(data: &Path, install: Install) -> std::io::Result<Saved> {
    if install.container {
        return Ok(Saved::OWN);
    }
    let file = path(data);
    if present(&file)? {
        let value = crate::sharing_host::read_json(&file)
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
        return Ok(serde_json::from_value(value)?);
    }
    let saved = if present(&data.join("sharing-node/state"))? && !present(&unused(data))? {
        Saved::OWN
    } else if install.configured
        || present(&data.join("sharing-host"))?
        || present(&data.join("sharing-tls/sharing-tls.key"))?
    {
        // Every earlier release that could share left one of these.
        Saved::HOST
    } else if install.bundled {
        Saved::OWN
    } else {
        // A build without the programs, from source for example: the host's
        // Tailscale is all it can use. Nothing is saved, but its first
        // sharing pass leaves `sharing-host`, and from then on it is an
        // earlier install that keeps the host.
        return Ok(Saved::HOST);
    };
    save(data, saved)?;
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    const NATIVE: Install = Install {
        container: false,
        bundled: true,
        configured: false,
    };

    #[test]
    fn a_new_install_uses_its_own_node_and_keeps_that_choice() {
        let data = tempfile::tempdir().expect("data");
        assert_eq!(resolve(data.path(), NATIVE).expect("new"), Saved::OWN);
        // What the running server creates later does not change the answer.
        std::fs::create_dir(data.path().join("sharing-host")).expect("host directory");
        std::fs::create_dir(data.path().join("sharing-tls")).expect("tls directory");
        std::fs::write(data.path().join("sharing-tls/sharing-tls.key"), "k").expect("key");
        assert_eq!(resolve(data.path(), NATIVE).expect("restart"), Saved::OWN);
    }

    #[test]
    fn every_trace_of_an_earlier_install_keeps_the_host() {
        for trace in ["sharing-host", "sharing-tls/sharing-tls.key"] {
            let data = tempfile::tempdir().expect("data");
            std::fs::create_dir_all(data.path().join(trace)).expect("trace");
            assert_eq!(resolve(data.path(), NATIVE).expect(trace), Saved::HOST);
            std::fs::remove_dir_all(data.path().join(trace)).expect("remove");
            assert_eq!(resolve(data.path(), NATIVE).expect(trace), Saved::HOST);
        }
        let data = tempfile::tempdir().expect("data");
        let configured = Install {
            configured: true,
            ..NATIVE
        };
        assert_eq!(resolve(data.path(), configured).expect("bind"), Saved::HOST);
    }

    #[test]
    fn a_container_always_uses_its_own_node_and_its_data_keeps_it() {
        let data = tempfile::tempdir().expect("data");
        std::fs::create_dir(data.path().join("sharing-host")).expect("old worker");
        let container = Install {
            container: true,
            ..NATIVE
        };
        assert_eq!(
            resolve(data.path(), container).expect("container"),
            Saved::OWN
        );
        std::fs::create_dir_all(data.path().join("sharing-node/state")).expect("state");
        assert_eq!(resolve(data.path(), NATIVE).expect("moved"), Saved::OWN);
    }

    #[test]
    fn an_install_without_the_programs_uses_the_host_and_decides_nothing() {
        let data = tempfile::tempdir().expect("data");
        let source = Install {
            bundled: false,
            ..NATIVE
        };
        assert_eq!(resolve(data.path(), source).expect("source"), Saved::HOST);
        assert!(!path(data.path()).exists());
        assert_eq!(resolve(data.path(), NATIVE).expect("packaged"), Saved::OWN);
    }

    #[test]
    fn an_install_without_the_programs_that_ran_sharing_keeps_the_host() {
        let data = tempfile::tempdir().expect("data");
        let source = Install {
            bundled: false,
            ..NATIVE
        };
        assert_eq!(resolve(data.path(), source).expect("source"), Saved::HOST);
        // What its first sharing pass creates.
        std::fs::create_dir(data.path().join("sharing-host")).expect("host directory");
        assert_eq!(resolve(data.path(), NATIVE).expect("packaged"), Saved::HOST);
    }

    #[test]
    fn a_kept_node_does_not_select_itself_when_the_choice_is_lost() {
        let data = tempfile::tempdir().expect("data");
        std::fs::create_dir_all(data.path().join("sharing-node/state")).expect("state");
        std::fs::create_dir(data.path().join("sharing-host")).expect("host directory");
        set_node_unused(data.path(), true).expect("mark");
        assert_eq!(resolve(data.path(), NATIVE).expect("lost"), Saved::HOST);
        // Chosen again, the node's state decides as before.
        std::fs::remove_file(path(data.path())).expect("lose the choice");
        set_node_unused(data.path(), false).expect("unmark");
        set_node_unused(data.path(), false).expect("unmark twice");
        assert_eq!(resolve(data.path(), NATIVE).expect("own"), Saved::OWN);
        // With no node directory there is nothing to mark.
        let empty = tempfile::tempdir().expect("data");
        set_node_unused(empty.path(), true).expect("no directory");
        assert!(!empty.path().join("sharing-node").exists());
    }

    #[test]
    fn an_unreadable_choice_is_an_error_and_never_a_default() {
        let data = tempfile::tempdir().expect("data");
        for damaged in [
            "",
            "{}",
            r#"{"route":"elsewhere"}"#,
            r#"{"route":"host","x":1}"#,
        ] {
            std::fs::write(path(data.path()), damaged).expect("write");
            resolve(data.path(), NATIVE).expect_err(damaged);
        }
        save(data.path(), Saved::SWITCHED).expect("save");
        assert_eq!(
            resolve(data.path(), NATIVE).expect("saved"),
            Saved::SWITCHED
        );
        assert_eq!(Saved::SWITCHED.route(), Route::OwnNode);
    }
}
