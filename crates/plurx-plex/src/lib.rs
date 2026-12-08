//! Cinema as a Plex *client*: link a Plex account, discover the servers it can
//! reach, choose a connection to each, and read their libraries.
//!
//! This is the client side of the Plex source connector
//! (docs/features/PLEX-SOURCE-CONNECTOR-PLAN.md). It is deliberately separate
//! from `plurx-compat-plex`, the façade that lets Plex *apps* talk to Cinema,
//! and it keeps Plex wire types out of `plurx-core` (REQ-PLEX-3).
//!
//! Tokens are carried as [`PlexToken`], which never prints its value, and are
//! sent only in the `X-Plex-Token` header.

pub mod metrics;
pub mod net;
pub mod playback;
pub mod pms;
pub mod subtitles;
pub mod token;
pub mod tv;

pub use pms::{PmsClient, PmsError, ServerTarget};
pub use token::PlexToken;
pub use tv::{
    ClientInfo, Connection, Pin, PinState, PlexAccount, PlexTvClient, Resource, Subscription,
    TvError,
};
