//! Plex servers as a Shared Libraries source kind (docs/features/PLEX-SOURCE-CONNECTOR-PLAN.md).
//!
//! `catalogue` maps a Plex server's wire items to the catalogue types every
//! Shared Libraries viewer already reads; `reader` answers the catalogue
//! reads for a Plex import from its server.

pub(crate) mod catalogue;
pub(crate) mod imports;
pub(crate) mod reader;
