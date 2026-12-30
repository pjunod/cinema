//! Current authorized file witnesses. No Source user or path crosses the wire.
use super::sharing::Backend;
use crate::{
    error::StoreError,
    secrets::SealedSecret,
    sharing::{invalid, is_hash, SourceId},
    sharing_catalogue::SourceCatalogueRecord,
    sharing_catalogue_details::SourceFileWitness,
};
use async_trait::async_trait;
use serde::Deserialize;
use uuid::Uuid;

/// Exact persisted revision vocabulary. Admission must regenerate this
/// expression in its atomic transaction using these fixed f/i/s aliases.
/// Caption bodies intentionally have their own future resource revisions.
///
/// The revision names the source object (path, size, mtime, scan) and the
/// facts a receiver reads, which `SourceFileWitness::playable_file` takes
/// from this same projection. Of `probe_json` a receiver reads only the
/// container's `chapters` and whether a probe exists, so that is all the
/// probe contributes: an allowlist, not the document. Everything else in
/// `probe_json` is either a scanner fact that also has its own column, or a
/// measurement the Source grafts in later (the HEVC census and scan verdict,
/// content encoding, the Dolby Vision levels, title and FEL records and their
/// queue). A measurement is of the bytes `size` and `mtime` already name, and
/// the Source re-plans from current stored facts inside every start, so
/// recording one never changes the revision a grant was witnessed against,
/// whether it lands in a Source's own planning, a background job, or the
/// middle of a session whose every resource request re-checks the revision.
/// Every whole-probe write (a rescan, the probe job) also writes
/// `scanned_at`, so a rescan still makes a new revision. So does the one
/// graft that re-classifies a row, the Dolby Vision packet-sample backfill
/// (`set_file_packet_sample_dolby_vision`), whose label and DV columns change
/// the revision in any case.
///
/// `chapters` is projected in SQLite's canonical (minified, order-kept) text
/// whatever the stored text's layout. The `CASE` fences the JSON functions
/// from a non-JSON probe, which is projected as stored and fails closed when
/// read; a NULL probe stays NULL (`probed: false`). `||''` makes the result
/// text, as the column is, rather than a JSON value `json_array` would embed
/// as an object. The leading element is the vocabulary's version: 2 since the
/// probe became an allowlist.
pub const FILE_REVISION_PROJECTION_SQL:&str="json_array(2,s.server_id,s.catalogue_epoch,CAST(i.library_id AS TEXT),CAST(i.id AS TEXT),CAST(f.id AS TEXT),f.path,f.size,f.mtime,f.duration_ms,f.container,f.video_codec,f.video_profile,f.video_codec_tag,f.field_order,f.width,f.height,f.bit_depth,f.hdr,f.hdr_format,f.bitrate,f.audio_streams,f.subtitle_streams,CASE WHEN json_valid(f.probe_json) THEN CASE WHEN json_type(f.probe_json,'$.chapters')='array' THEN json_object('chapters',json(json_extract(f.probe_json,'$.chapters')))||'' ELSE '{}' END ELSE f.probe_json END,f.scanned_at,f.audio_offset_ms,f.dv_profile,f.dv_level,f.dv_bl_compat_id,f.dv_el_present,f.dv_rpu_present,f.max_cll,f.max_fall,f.mastering_max_luminance,f.luminance_source,json((SELECT json_group_array(json_array(json_extract(c.value,'$.source_size'),json_extract(c.value,'$.source_mtime'),json_extract(c.value,'$.provider_file_id'),json_extract(c.value,'$.language'),json_extract(c.value,'$.title'),json_extract(c.value,'$.hearing_impaired'),json_extract(c.value,'$.forced'))) FROM json_each(coalesce(f.downloaded_subtitles,'[]')) c)))";

/// CASE, rather than optimizer-dependent AND evaluation, fences construction
/// of the private projection behind raw-field and serialized-byte limits.
fn revision_bounds() -> (String, String) {
    let text = [
        "path",
        "container",
        "video_codec",
        "video_profile",
        "video_codec_tag",
        "field_order",
        "hdr",
        "hdr_format",
        "luminance_source",
        "audio_streams",
        "subtitle_streams",
        "probe_json",
    ];
    let facts = [
        "size",
        "mtime",
        "duration_ms",
        "width",
        "height",
        "bit_depth",
        "bitrate",
        "scanned_at",
        "audio_offset_ms",
        "dv_profile",
        "dv_level",
        "dv_bl_compat_id",
        "dv_el_present",
        "dv_rpu_present",
        "max_cll",
        "max_fall",
        "mastering_max_luminance",
    ];
    let mut raw = vec![
        "length(CAST(f.path AS BLOB))<=32768".to_owned(),
        "coalesce(length(CAST(f.probe_json AS BLOB)),0)<=1048576".into(),
        "coalesce(length(CAST(f.audio_streams AS BLOB)),0)<=65536".into(),
        "coalesce(length(CAST(f.subtitle_streams AS BLOB)),0)<=262144".into(),
        "coalesce(length(CAST(f.downloaded_subtitles AS BLOB)),0)<=4194304".into(),
    ];
    raw.extend(
        text[1..9]
            .iter()
            .map(|field| format!("coalesce(length(CAST(f.{field} AS BLOB)),0)<=512")),
    );
    raw.extend(
        facts
            .iter()
            .map(|field| format!("typeof(f.{field}) IN ('integer','null')")),
    );
    let estimate = text
        .iter()
        .map(|field| format!("length(CAST(json_quote(f.{field}) AS BLOB))"))
        .collect::<Vec<_>>()
        .join("+");
    // Caption metadata is bounded by its raw source field before this nested
    // expression runs. Caption bodies never enter the canonical witness.
    let caption="json((SELECT json_group_array(json_array(json_extract(c.value,'$.source_size'),json_extract(c.value,'$.source_mtime'),json_extract(c.value,'$.provider_file_id'),json_extract(c.value,'$.language'),json_extract(c.value,'$.title'),json_extract(c.value,'$.hearing_impaired'),json_extract(c.value,'$.forced'))) FROM json_each(coalesce(f.downloaded_subtitles,'[]')) c))";
    (
        raw.join(" AND "),
        format!("1024+{estimate}+length(CAST({caption} AS BLOB))"),
    )
}
pub fn file_revision_guarded_projection_sql() -> String {
    let (raw, estimate) = revision_bounds();
    format!("CASE WHEN {raw} THEN CASE WHEN {estimate}<=2097152 THEN {FILE_REVISION_PROJECTION_SQL} ELSE NULL END ELSE NULL END")
}

/// Private snapshots never implement Serialize or Debug.
pub struct SourceItemSnapshot {
    pub record: SourceCatalogueRecord,
    pub server: Uuid,
    pub epoch: Uuid,
    pub files: Vec<SourceFileWitness>,
    pub presentation: Option<crate::sharing_catalogue_details::SourceItemPresentation>,
}
pub enum SourceDetailsRead<T> {
    Authorized(T),
    Unavailable,
    Capacity,
}

#[async_trait]
pub trait SharingSourceDetailsStore: Send + Sync {
    async fn source_item_details_snapshot(
        &self,
        credential_hash: &str,
        grant: Uuid,
        item: SourceId,
    ) -> Result<SourceDetailsRead<SourceItemSnapshot>, StoreError> {
        self.source_item_details_snapshot_with_presentation(credential_hash, grant, item, false)
            .await
    }
    async fn source_item_details_snapshot_with_presentation(
        &self,
        credential_hash: &str,
        grant: Uuid,
        item: SourceId,
        include_presentation: bool,
    ) -> Result<SourceDetailsRead<SourceItemSnapshot>, StoreError>;
    /// Current tuple authority for a captured details response. Revision changes
    /// do not revoke metadata; deletion, movement and effective scope do.
    async fn source_content_files_authorized(
        &self,
        grant: Uuid,
        server: Uuid,
        epoch: Uuid,
        files: &[(SourceId, SourceId, SourceId)],
    ) -> Result<bool, StoreError>;
    /// Read existing purpose material only. Absence is unavailable; this never
    /// creates a key and never changes a Source identity or epoch.
    async fn source_catalogue_revision_key(
        &self,
        server: Uuid,
        epoch: Uuid,
    ) -> Result<Option<SealedSecret>, StoreError>;
    /// A wire revision alone cannot construct this server-only witness.
    async fn source_item_file_witness(
        &self,
        credential_hash: &str,
        grant: Uuid,
        item: SourceId,
        file: SourceId,
    ) -> Result<SourceDetailsRead<SourceFileWitness>, StoreError>;
}
#[async_trait]
impl<T: Backend> SharingSourceDetailsStore for T {
    async fn source_content_files_authorized(
        &self,
        grant: Uuid,
        server: Uuid,
        epoch: Uuid,
        files: &[(SourceId, SourceId, SourceId)],
    ) -> Result<bool, StoreError> {
        if files.len() > 64 {
            return Err(invalid());
        }
        super::sharing_catalogue_source::ready(self).await?;
        let tuples = serde_json::to_string(files).map_err(|_| invalid())?;
        let rows=self.sharing_read("SELECT json_quote(EXISTS(SELECT 1 FROM sharing_exports e JOIN sharing_identity s ON s.singleton=1 WHERE e.id=$1 AND e.state='active' AND s.server_id=$2 AND s.catalogue_epoch=$3 AND EXISTS(SELECT 1 FROM item_identity_watermark WHERE singleton=1 AND importing=0) AND NOT EXISTS(SELECT 1 FROM json_each($4) r WHERE NOT EXISTS(SELECT 1 FROM files f JOIN items i ON i.id=f.item_id JOIN libraries l ON l.id=i.library_id JOIN sharing_export_libraries x ON x.library_id=l.id AND x.grant_id=e.id WHERE CAST(l.id AS TEXT)=json_extract(r.value,'$[0]') AND CAST(i.id AS TEXT)=json_extract(r.value,'$[1]') AND CAST(f.id AS TEXT)=json_extract(r.value,'$[2]') AND l.kind IN ('movies','shows') AND i.kind IN ('movie','episode'))))) AS payload",vec![grant.into(),server.into(),epoch.into(),tuples.into()]).await?;
        Ok(rows.len() == 1 && rows[0] == "1")
    }
    async fn source_item_details_snapshot_with_presentation(
        &self,
        hash: &str,
        grant: Uuid,
        item: SourceId,
        include_presentation: bool,
    ) -> Result<SourceDetailsRead<SourceItemSnapshot>, StoreError> {
        if !is_hash(hash) {
            return Err(invalid());
        }
        super::sharing_catalogue_source::ready(self).await?;
        let (raw, estimate) = revision_bounds();
        let projection = file_revision_guarded_projection_sql();
        // The aggregate estimate runs before canonical projections are built.
        // LIMIT 65 is a refusal sentinel, never a truncated file listing.
        let record = super::sharing_catalogue_source::RECORD;
        // Keep enrichment in the same authorized snapshot as item/file facts.
        // Five rating rows are a refusal sentinel; the wire accepts at most four.
        let presentation = "CASE WHEN coalesce(length(CAST(i.air_date AS BLOB)),0)<=32 AND coalesce(length(CAST(i.imdb_id AS BLOB)),0)<=128 THEN json_object('runtime_ms',i.runtime_ms,'air_date',i.air_date,'tmdb_id',CASE WHEN i.tmdb_id IS NULL THEN NULL ELSE CAST(i.tmdb_id AS TEXT) END,'imdb_id',i.imdb_id,'ratings',json((SELECT json_group_array(json_object('source',r.source,'value',r.value,'scale',r.scale,'votes',r.votes)) FROM (SELECT source,value,scale,votes FROM library_annotations_ratings WHERE item_id=i.id ORDER BY source LIMIT 5) r))) ELSE NULL END";
        let presentation = if include_presentation {
            presentation
        } else {
            "NULL"
        };
        let sql=format!("WITH allowed AS (SELECT i.id FROM sharing_exports e JOIN sharing_identity s ON s.singleton=1 AND length(CAST(s.server_id AS BLOB))=36 AND length(CAST(s.catalogue_epoch AS BLOB))=36 JOIN sharing_export_libraries x ON x.grant_id=e.id JOIN libraries l ON l.id=x.library_id JOIN items i ON i.library_id=l.id WHERE e.id=$1 AND e.token_hash=$2 AND e.state='active' AND i.id=$3 AND i.kind IN ('movie','show','season','episode') AND l.kind IN ('movies','shows') AND EXISTS(SELECT 1 FROM item_identity_watermark WHERE singleton=1 AND importing=0)), bounded_files AS (SELECT f.id FROM files f WHERE f.item_id=$3 ORDER BY f.id LIMIT 65), capacity AS (SELECT count(*) AS n,coalesce(sum(CASE WHEN {raw} THEN {estimate} ELSE 8388609 END),0) AS bytes FROM bounded_files b JOIN files f ON f.id=b.id) SELECT json_object('server',s.server_id,'epoch',s.catalogue_epoch,'record',json({record}),'presentation',json({presentation}),'projections',CASE WHEN c.n<=64 AND c.bytes<=8388608 THEN json((SELECT json_group_array(({projection})||'') FROM bounded_files b JOIN files f ON f.id=b.id)) ELSE NULL END) AS payload FROM allowed a JOIN items i ON i.id=a.id JOIN sharing_identity s ON s.singleton=1 CROSS JOIN capacity c");
        let rows = self
            .sharing_read(
                &sql,
                vec![
                    grant.into(),
                    hash.to_owned().into(),
                    item.as_str().parse::<i64>().map_err(|_| invalid())?.into(),
                ],
            )
            .await?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Row {
            server: Uuid,
            epoch: Uuid,
            record: Option<SourceCatalogueRecord>,
            projections: Option<Vec<Option<String>>>,
            presentation: Option<crate::sharing_catalogue_details::SourceItemPresentation>,
        }
        if rows.len() > 1 {
            return Err(invalid());
        }
        let Some(row) = rows.first() else {
            return Ok(SourceDetailsRead::Unavailable);
        };
        let row: Row = serde_json::from_str(row).map_err(|_| invalid())?;
        let (Some(record), Some(projections)) = (row.record, row.projections) else {
            return Ok(SourceDetailsRead::Capacity);
        };
        let mut presentation = row.presentation;
        if include_presentation && presentation.is_none() {
            return Ok(SourceDetailsRead::Capacity);
        }
        record.item.validate().map_err(|_| invalid())?;
        if let Some(presentation) = &mut presentation {
            presentation.validate()?;
            presentation.ratings.sort_by_key(|rating| rating.source);
        }
        if record.item.item_id != item || projections.len() > 64 {
            return Err(invalid());
        }
        let mut files = Vec::with_capacity(projections.len());
        for projection in projections {
            let Some(projection) = projection else {
                return Ok(SourceDetailsRead::Capacity);
            };
            let value: serde_json::Value =
                serde_json::from_str(&projection).map_err(|_| invalid())?;
            let file = SourceId::parse(value[5].as_str().ok_or_else(invalid)?)?;
            files.push(SourceFileWitness::from_current_projection(
                row.server,
                row.epoch,
                record.item.library_id.clone(),
                item.clone(),
                file,
                projection,
            )?);
        }
        Ok(SourceDetailsRead::Authorized(SourceItemSnapshot {
            record,
            server: row.server,
            epoch: row.epoch,
            files,
            presentation,
        }))
    }
    async fn source_catalogue_revision_key(
        &self,
        server: Uuid,
        epoch: Uuid,
    ) -> Result<Option<SealedSecret>, StoreError> {
        let rows = self.sharing_revision_key_rows().await?;
        let envelopes = super::sharing::revision_key_envelopes(rows.clone())?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let value: serde_json::Value = serde_json::from_str(row).map_err(|_| invalid())?;
        if value["server_id"].as_str() != Some(server.to_string().as_str())
            || value["catalogue_epoch"].as_str() != Some(epoch.to_string().as_str())
        {
            return Ok(None);
        }
        Ok(envelopes.into_iter().next())
    }
    async fn source_item_file_witness(
        &self,
        hash: &str,
        grant: Uuid,
        item: SourceId,
        file: SourceId,
    ) -> Result<SourceDetailsRead<SourceFileWitness>, StoreError> {
        if !is_hash(hash) {
            return Err(invalid());
        }
        super::sharing_catalogue_source::ready(self).await?;
        let projection = file_revision_guarded_projection_sql();
        let sql=format!("SELECT json_object('server',s.server_id,'epoch',s.catalogue_epoch,'library',CAST(i.library_id AS TEXT),'item',CAST(i.id AS TEXT),'file',CAST(f.id AS TEXT),'projection',({projection})||'') AS payload FROM sharing_exports e JOIN sharing_identity s ON s.singleton=1 JOIN sharing_export_libraries x ON x.grant_id=e.id JOIN libraries l ON l.id=x.library_id JOIN items i ON i.library_id=l.id JOIN files f ON f.item_id=i.id WHERE length(CAST(s.server_id AS BLOB))=36 AND length(CAST(s.catalogue_epoch AS BLOB))=36 AND e.id=$1 AND e.token_hash=$2 AND e.state='active' AND i.id=$3 AND f.id=$4 AND i.kind IN ('movie','episode') AND l.kind IN ('movies','shows') AND EXISTS(SELECT 1 FROM item_identity_watermark WHERE singleton=1 AND importing=0)");
        let rows = self
            .sharing_read(
                &sql,
                vec![
                    grant.into(),
                    hash.to_owned().into(),
                    item.as_str().parse::<i64>().map_err(|_| invalid())?.into(),
                    file.as_str().parse::<i64>().map_err(|_| invalid())?.into(),
                ],
            )
            .await?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Row {
            server: String,
            epoch: String,
            library: SourceId,
            item: SourceId,
            file: SourceId,
            projection: Option<String>,
        }
        if rows.len() > 1 {
            return Err(invalid());
        }
        match rows.first() {
            None => Ok(SourceDetailsRead::Unavailable),
            Some(row) => {
                let row: Row = serde_json::from_str(row).map_err(|_| invalid())?;
                let uuid = |value: &str| -> Result<Uuid, StoreError> {
                    let id = Uuid::parse_str(value).map_err(|_| invalid())?;
                    if id.to_string() != value {
                        return Err(invalid());
                    }
                    Ok(id)
                };
                if row.item != item || row.file != file {
                    return Err(invalid());
                }
                let Some(projection) = row.projection else {
                    return Ok(SourceDetailsRead::Capacity);
                };
                Ok(SourceDetailsRead::Authorized(
                    SourceFileWitness::from_current_projection(
                        uuid(&row.server)?,
                        uuid(&row.epoch)?,
                        row.library,
                        row.item,
                        row.file,
                        projection,
                    )?,
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{LibraryKind, NewLibrary},
        secrets::CredentialKey,
        sharing::{InvitationRecord, ShareClaim},
        sharing_catalogue_details::CatalogueRevisionKey,
        store::{LibraryStore, SharingStore, SqliteStore},
    };
    use std::path::PathBuf;
    async fn current(store: &SqliteStore, grant: Uuid) -> SourceFileWitness {
        match store
            .source_item_file_witness(
                &"b".repeat(64),
                grant,
                SourceId::parse("9007199254740993").expect("item"),
                SourceId::parse("9223372036854775807").expect("file"),
            )
            .await
            .expect("current snapshot")
        {
            SourceDetailsRead::Authorized(witness) => witness,
            _ => panic!("expected currently authorized witness"),
        }
    }
    /// One exported HEVC movie whose file row stores `probe`, with a current
    /// grant and the catalogue's revision key: the Source's view of a shared
    /// file before any graft.
    async fn exported_hevc_file(probe: &str) -> (SqliteStore, Uuid, CatalogueRevisionKey) {
        let store = SqliteStore::open_in_memory().expect("memory");
        let identity = store.sharing_identity(1000).await.expect("identity");
        let library = store
            .create_library(&NewLibrary {
                name: "Exported movies".into(),
                kind: LibraryKind::Movies,
                paths: vec![PathBuf::from("/synthetic")],
                anime: false,
            })
            .await
            .expect("library")
            .id;
        let grant = Uuid::new_v4();
        let invitation = Uuid::new_v4();
        store
            .create_share_invitation(InvitationRecord {
                id: invitation,
                token_hash: "a".repeat(64),
                library_ids: vec![library],
                created_at_ms: 1000,
                expires_at_ms: 2000,
            })
            .await
            .expect("invitation");
        store
            .claim_share(ShareClaim {
                invitation_id: invitation,
                invitation_hash: "a".repeat(64),
                claim_id: Uuid::new_v4(),
                grant_id: grant,
                recipient_server_id: Uuid::new_v4(),
                recipient_name: "synthetic".into(),
                credential_hash: "b".repeat(64),
                now_ms: 1001,
            })
            .await
            .expect("claim");
        store.approve_share(grant, 1, 1002).await.expect("approve");
        store
            .sharing_txn(
                super::super::sharing_catalogue_source::candidate_statements()
                    .into_iter()
                    .chain(
                        super::super::sharing_catalogue_source::candidate_item_identity_statements(
                        ),
                    )
                    .map(|sql| (sql, vec![]))
                    .collect(),
            )
            .await
            .expect("candidate qualified layout fixture");
        store.sharing_txn(vec![
            ("INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(9007199254740993,$1,'movie','Movie','movie')".into(),vec![library.into()]),
            ("INSERT INTO files(id,item_id,path,size,mtime,video_codec,dv_profile,dv_el_present,probe_json,scanned_at) VALUES(9223372036854775807,9007199254740993,'/private/synthetic.mkv',20,1000,'hevc',7,1,$1,1000)".into(),vec![probe.to_owned().into()]),
        ]).await.expect("current HEVC file fixture");
        let sealing = CredentialKey::from_bytes([17; 32]);
        let envelope =
            CatalogueRevisionKey::generate_sealed(&sealing, identity.clone()).expect("purpose key");
        let key =
            CatalogueRevisionKey::open(&sealing, identity.clone(), &envelope).expect("stable key");
        (store, grant, key)
    }

    /// A probe stored the way a scan stores it: serde's minified text.
    fn scanned_probe(chapters: bool) -> String {
        let mut probe = serde_json::json!({
            "format": {"filename": "/private/synthetic.mkv", "duration": "7200.5"},
            "streams": [{"codec_name": "hevc", "extradata_size": 2462, "width": 3840}],
            "plurx_probe_reporter": "ffprobe version 8.1.2"
        });
        if chapters {
            probe["chapters"] = serde_json::json!([
                {"id": 0, "start_time": "0.000000", "end_time": "1.500000", "tags": {"title": "Opening"}}
            ]);
        }
        probe.to_string()
    }

    /// Recording the HEVC parameter-set census is not a change in the shared
    /// file. A Source start that measures it, or a background index pass that
    /// does, must leave the revision a grant was witnessed against standing;
    /// before the census left the projection, the graft re-keyed the file and
    /// a Source could only copy an uncensused title with its in-band
    /// parameter sets deleted.
    #[tokio::test]
    async fn recording_the_hevc_census_keeps_the_shared_file_revision() {
        use crate::store::MediaStore;
        use crate::transcode::hevc_census::PROBE_KEY;
        let probe = scanned_probe(true);
        let (store, grant, key) = exported_hevc_file(&probe).await;

        let before = current(&store, grant).await;
        let census = r#"{"revision":1,"verdict":"varying","size":20,"mtime":1000,"samples":7,"differing":3}"#;
        assert!(store
            .merge_file_probe_hevc_parameter_sets(9223372036854775807, 20, 1000, census)
            .await
            .expect("graft"));
        let grafted = store
            .get_file_probe_json(9223372036854775807)
            .await
            .expect("probe")
            .expect("stored probe");
        assert!(grafted.contains(PROBE_KEY), "the census was recorded");
        let after = current(&store, grant).await;
        assert_eq!(after.canonical_projection(), before.canonical_projection());
        assert_eq!(
            key.file_revision(&after).expect("revision").as_str(),
            key.file_revision(&before).expect("revision").as_str()
        );

        // A re-measured census replaces the record and still keys nothing.
        let constant = r#"{"revision":1,"verdict":"constant","size":20,"mtime":1000,"samples":7,"differing":0}"#;
        assert!(store
            .merge_file_probe_hevc_parameter_sets(9223372036854775807, 20, 1000, constant)
            .await
            .expect("graft"));
        assert_eq!(
            current(&store, grant).await.canonical_projection(),
            before.canonical_projection()
        );

        // A probe stored pretty-printed is projected in the same canonical
        // text, so the graft's rewrite of it does not re-key it either.
        let document: serde_json::Value = serde_json::from_str(&probe).expect("probe");
        store
            .sharing_txn(vec![(
                "UPDATE files SET probe_json=$1".into(),
                vec![serde_json::to_string_pretty(&document)
                    .expect("pretty probe")
                    .into()],
            )])
            .await
            .expect("pretty probe");
        let pretty = current(&store, grant).await;
        assert_eq!(pretty.canonical_projection(), before.canonical_projection());
        assert!(store
            .merge_file_probe_hevc_parameter_sets(9223372036854775807, 20, 1000, census)
            .await
            .expect("graft"));
        assert_eq!(
            current(&store, grant).await.canonical_projection(),
            before.canonical_projection()
        );

        // Still a projection of the receiver's facts: changed chapters, or a
        // rescan, are a new revision.
        store
            .sharing_txn(vec![(
                "UPDATE files SET probe_json=json_set(probe_json,'$.chapters[0].tags.title','Prologue')".into(),
                vec![],
            )])
            .await
            .expect("changed chapters");
        assert_ne!(
            current(&store, grant).await.canonical_projection(),
            before.canonical_projection()
        );
        store
            .sharing_txn(vec![(
                "UPDATE files SET probe_json=$1,scanned_at=2000".into(),
                vec![probe.clone().into()],
            )])
            .await
            .expect("rescan");
        assert_ne!(
            current(&store, grant).await.canonical_projection(),
            before.canonical_projection()
        );
    }

    /// Every measurement the Source grafts into `probe_json` after a share
    /// was witnessed leaves the revision standing. Before the probe became an
    /// allowlist, each one re-keyed the file: the quality catalog's HEVC scan
    /// verdict, written inside a Source start's own planning, made the Source
    /// refuse its own start (`final_tuple_revision_switch_grant`), and a
    /// background graft (Dolby Vision levels, content encoding, the title and
    /// FEL records) during a shared playback refused every later playlist and
    /// segment the receiver asked for, because each one re-checks the live
    /// revision. A key no one has written yet keys nothing either, so a future
    /// graft is covered by construction, as long as the whole probe stays
    /// within the projection's size bounds.
    #[tokio::test]
    async fn measurement_grafts_keep_the_shared_file_revision() {
        use crate::store::MediaStore;
        let (store, grant, key) = exported_hevc_file(&scanned_probe(true)).await;
        let before = current(&store, grant).await;
        let file = 9223372036854775807;
        let unchanged = |stage: &'static str, witness: SourceFileWitness| {
            assert_eq!(
                witness.canonical_projection(),
                before.canonical_projection(),
                "{stage} re-keyed the shared file"
            );
            assert_eq!(
                key.file_revision(&witness).expect("revision").as_str(),
                key.file_revision(&before).expect("revision").as_str(),
                "{stage} moved the revision"
            );
        };
        assert!(store
            .merge_file_probe_hevc_scan(file, 20, 1000, r#"{"scan":"progressive"}"#)
            .await
            .expect("HEVC scan graft"));
        unchanged("the HEVC scan verdict", current(&store, grant).await);
        assert!(store
            .merge_file_probe_content_encoding(
                file,
                20,
                1000,
                r#"{"outcome":"measured","windows":[]}"#
            )
            .await
            .expect("content encoding graft"));
        unchanged("the content encoding report", current(&store, grant).await);
        assert!(store
            .merge_file_probe_dv_levels(
                file,
                20,
                1000,
                &crate::scan::dv_levels::DvLevelsRecord::unreadable("synthetic"),
            )
            .await
            .expect("DV levels graft"));
        unchanged("the Dolby Vision levels", current(&store, grant).await);
        // The title scan's publish trigger, and the FEL
        // queue and verdicts, write whole top-level records the same way.
        for (stage, sql) in [
            ("the Dolby Vision title", "UPDATE files SET probe_json=json_set(probe_json,'$.plurx_dv_title_v1',json('{\"schema\":1,\"complete\":true}'))"),
            ("a FEL recipe request", "UPDATE files SET probe_json=json_set(probe_json,'$.plurx_dv_fel_requests_v3',json('{\"r\":{\"identity\":\"r\",\"source_size\":20,\"source_mtime\":1000}}'))"),
            ("a FEL recipe verdict", "UPDATE files SET probe_json=json_set(json_remove(probe_json,'$.plurx_dv_fel_requests_v3.r'),'$.plurx_dv_fel_variants_v3',json('{\"r\":{\"verdict\":{\"measured_at_ms\":1}}}'))"),
            ("a FEL verdict", "UPDATE files SET probe_json=json_set(probe_json,'$.plurx_dv_fel_v1',json('{\"verdict\":\"qualified\"}'))"),
            ("the title's removal", "UPDATE files SET probe_json=json_remove(probe_json,'$.plurx_dv_title_v1')"),
            ("an unnamed future graft", "UPDATE files SET probe_json=json_set(probe_json,'$.plurx_some_later_measurement_v1',json('[1,2,3]'))"),
        ] {
            store
                .sharing_txn(vec![(sql.into(), vec![])])
                .await
                .expect("graft");
            unchanged(stage, current(&store, grant).await);
        }
    }

    /// Chapters are a fact of the source a receiver presents, so grafting
    /// them into an older probe that has none is a new revision, and the
    /// receiver's facts then carry them. A NULL probe stays unprobed, and a
    /// probe that is not JSON still fails closed.
    #[tokio::test]
    async fn the_chapters_graft_is_a_new_revision_the_receiver_reads() {
        use crate::store::MediaStore;
        let (store, grant, key) = exported_hevc_file(&scanned_probe(false)).await;
        let before = current(&store, grant).await;
        let facts = before.playable_file(&key).expect("receiver facts");
        assert!(facts.probed && facts.chapters.is_empty());
        store
            .merge_file_probe_chapters_if_missing(
                9223372036854775807,
                20,
                1000,
                r#"[{"id":0,"start_time":"0.000000","end_time":"1.500000","tags":{"title":"Opening"}}]"#,
            )
            .await
            .expect("chapters graft");
        let after = current(&store, grant).await;
        assert_ne!(
            key.file_revision(&after).expect("revision").as_str(),
            key.file_revision(&before).expect("revision").as_str()
        );
        let facts = after.playable_file(&key).expect("receiver facts");
        assert_eq!(facts.chapters.len(), 1);
        assert_eq!(facts.chapters[0].title, "Opening");
        assert_eq!(facts.chapters[0].end_ms, 1500);

        store
            .sharing_txn(vec![("UPDATE files SET probe_json=NULL".into(), vec![])])
            .await
            .expect("unprobed");
        let facts = current(&store, grant)
            .await
            .playable_file(&key)
            .expect("unprobed facts");
        assert!(!facts.probed && facts.chapters.is_empty());
        store
            .sharing_txn(vec![(
                "UPDATE files SET probe_json='not a probe'".into(),
                vec![],
            )])
            .await
            .expect("malformed probe");
        assert!(current(&store, grant).await.playable_file(&key).is_err());
    }

    /// A Dolby Vision title found only in its own pictures (the packet-sample
    /// graft, no record) crosses the shared wire in the closed shape every
    /// receiver version decodes. The in-band-only fact stays on the Source,
    /// whose planning snapshot projects it and which plans every shared
    /// decision and Start; the receiver gets the same labels a Local client
    /// does and no fact it could take for a record to preserve.
    #[tokio::test]
    async fn an_in_band_only_title_crosses_the_shared_wire_in_its_closed_shape() {
        use crate::store::MediaStore;
        let sampled = r#"{"streams":[{"index":0,"codec_type":"video","codec_name":"hevc","color_transfer":"smpte2084"}],"plurx_dv_packet_sample_v1":{"origin":"source_packet_sample","stream_index":0,"sampled_profile":8,"packets":16,"base_transfer":"smpte2084"}}"#;
        let (store, grant, key) = exported_hevc_file(sampled).await;
        // The columns the scanner writes for a sampled Profile 8.
        store
            .sharing_txn(vec![(
                "UPDATE files SET hdr='dolby_vision',hdr_format='Dolby Vision · Profile 8 (HDR10-compatible)',dv_profile=8,dv_el_present=NULL,dv_rpu_present=1".into(),
                vec![],
            )])
            .await
            .expect("sampled columns");
        let local = store
            .get_file(9223372036854775807)
            .await
            .expect("local read")
            .expect("local file");
        assert!(local.dolby_vision.in_band_only);

        let facts = current(&store, grant)
            .await
            .playable_file(&key)
            .expect("receiver facts");
        assert_eq!(facts.dolby_vision.profile, Some(8));
        assert_eq!(facts.dolby_vision.rpu_present, Some(true));
        assert_eq!(facts.dolby_vision.level, None);
        assert_eq!(facts.dolby_vision.bl_compat_id, None);
        assert_eq!(facts.dolby_vision.el_present, None);
        // Label parity: the shared file says what the Local file says.
        assert_eq!(facts.hdr, local.hdr);
        assert_eq!(facts.hdr_format, local.hdr_format);

        // The pre-#2679 closed shape: exactly the five record-shaped fields,
        // nothing a receiver would refuse under `deny_unknown_fields`.
        let wire = serde_json::to_value(&facts).expect("wire JSON");
        let mut dolby = wire["dolby_vision"]
            .as_object()
            .expect("dolby_vision object")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        dolby.sort();
        assert_eq!(
            dolby,
            [
                "bl_compat_id",
                "el_present",
                "level",
                "profile",
                "rpu_present"
            ]
        );
        assert!(!wire.to_string().contains("in_band"));
        assert!(!wire.to_string().contains("plurx_dv_packet_sample_v1"));
        let decoded: crate::sharing_catalogue_details::SourcePlayableFile =
            serde_json::from_value(wire).expect("a receiver's closed decode");
        decoded.validate().expect("valid receiver facts");
    }

    #[tokio::test]
    async fn sharing_catalogue_file_witness_queries_current_authority_and_short_circuits_capacity()
    {
        let directory = tempfile::tempdir().expect("details fixtures");
        for store in [
            SqliteStore::open_in_memory().expect("memory"),
            SqliteStore::open(&directory.path().join("details.sqlite")).expect("pooled"),
        ] {
            let identity = store.sharing_identity(1000).await.expect("identity");
            let library = store
                .create_library(&NewLibrary {
                    name: "Exported movies".into(),
                    kind: LibraryKind::Movies,
                    paths: vec![PathBuf::from("/synthetic")],
                    anime: false,
                })
                .await
                .expect("library")
                .id;
            let grant = Uuid::new_v4();
            let invitation = Uuid::new_v4();
            store
                .create_share_invitation(InvitationRecord {
                    id: invitation,
                    token_hash: "a".repeat(64),
                    library_ids: vec![library],
                    created_at_ms: 1000,
                    expires_at_ms: 2000,
                })
                .await
                .expect("invitation");
            store
                .claim_share(ShareClaim {
                    invitation_id: invitation,
                    invitation_hash: "a".repeat(64),
                    claim_id: Uuid::new_v4(),
                    grant_id: grant,
                    recipient_server_id: Uuid::new_v4(),
                    recipient_name: "synthetic".into(),
                    credential_hash: "b".repeat(64),
                    now_ms: 1001,
                })
                .await
                .expect("claim");
            store.approve_share(grant, 1, 1002).await.expect("approve");
            store.sharing_txn(super::super::sharing_catalogue_source::candidate_statements().into_iter().chain(super::super::sharing_catalogue_source::candidate_item_identity_statements()).map(|sql|(sql,vec![])).collect()).await.expect("candidate qualified layout fixture");
            let captions=serde_json::json!([{"source_size":20,"source_mtime":1000,"provider_file_id":7,"language":"en","title":"English","hearing_impaired":false,"forced":false,"vtt":"PRIVATE CAPTION BODY"}]).to_string();
            store.sharing_txn(vec![("INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(9007199254740993,$1,'movie','Movie','movie')".into(),vec![library.into()]),("INSERT INTO files(id,item_id,path,size,mtime,probe_json,downloaded_subtitles) VALUES(9223372036854775807,9007199254740993,'/private/synthetic.mkv',20,1000,'PRIVATE PROBE',$1)".into(),vec![captions.into()])]).await.expect("private current file fixture");
            let witness = current(&store, grant).await;
            assert!(witness
                .canonical_projection()
                .contains("/private/synthetic.mkv"));
            assert!(!witness
                .canonical_projection()
                .contains("PRIVATE CAPTION BODY"));
            let sealing = CredentialKey::from_bytes([17; 32]);
            let envelope = CatalogueRevisionKey::generate_sealed(&sealing, identity.clone())
                .expect("purpose key");
            let key = CatalogueRevisionKey::open(&sealing, identity.clone(), &envelope)
                .expect("stable key");
            assert!(store
                .source_catalogue_revision_key(identity.server_id, identity.catalogue_epoch)
                .await
                .expect("read never initializes absent key")
                .is_none());
            store
                .sharing_txn(vec![
                    (
                        super::super::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA
                            .into(),
                        vec![],
                    ),
                    (
                        "INSERT INTO sharing_catalogue_keys VALUES(1,$1,$2,$3)".into(),
                        vec![
                            identity.server_id.into(),
                            identity.catalogue_epoch.into(),
                            envelope.as_stored().to_owned().into(),
                        ],
                    ),
                ])
                .await
                .expect("fixture-only purpose key provisioning");
            let loaded = store
                .source_catalogue_revision_key(identity.server_id, identity.catalogue_epoch)
                .await
                .expect("current binding")
                .expect("existing key");
            assert!(loaded.as_stored() == envelope.as_stored());
            assert!(store
                .source_catalogue_revision_key(identity.server_id, Uuid::new_v4())
                .await
                .expect("wrong epoch")
                .is_none());
            store.sharing_txn(vec![("UPDATE files SET probe_json=$1".into(),vec![r#"{"chapters":[{"start_time":"0","end_time":"1.5","tags":{"title":"Opening"}}],"private":"PRIVATE PROBE"}"#.to_owned().into()])]).await.expect("bounded valid probe");
            let item = SourceId::parse("9007199254740993").expect("item");
            let file = SourceId::parse("9223372036854775807").expect("file");
            store.sharing_txn(vec![("UPDATE items SET runtime_ms=7200000,air_date='2024-06-10',tmdb_id=9007199254740993,imdb_id='tt1234567' WHERE id=9007199254740993".into(),vec![]),("INSERT INTO library_annotations_ratings(item_id,source,value,scale,votes) VALUES(9007199254740993,'imdb',8.2,10,1200)".into(),vec![])]).await.expect("cached public enrichment");
            let read = store
                .source_item_details_snapshot(&"b".repeat(64), grant, item.clone())
                .await
                .expect("one consistent detail query");
            let SourceDetailsRead::Authorized(snapshot) = read else {
                panic!("expected details")
            };
            assert_eq!(snapshot.files.len(), 1);
            assert!(
                snapshot.presentation.is_none(),
                "legacy reads keep their old projection"
            );
            let SourceDetailsRead::Authorized(enriched) = store
                .source_item_details_snapshot_with_presentation(
                    &"b".repeat(64),
                    grant,
                    item.clone(),
                    true,
                )
                .await
                .expect("authorized cached enrichment")
            else {
                panic!("expected enriched snapshot")
            };
            let presentation = enriched.presentation.expect("requested presentation");
            assert_eq!(presentation.runtime_ms, Some(7200000));
            assert_eq!(presentation.air_date.as_deref(), Some("2024-06-10"));
            assert_eq!(
                presentation.tmdb_id.expect("provider ID").as_str(),
                "9007199254740993"
            );
            assert_eq!(presentation.imdb_id.as_deref(), Some("tt1234567"));
            assert_eq!(presentation.ratings.len(), 1);
            assert_eq!(presentation.ratings[0].value, 8.2);
            assert_eq!(presentation.ratings[0].votes, Some(1200));
            assert!(matches!(
                store
                    .source_item_details_snapshot_with_presentation(
                        &"c".repeat(64),
                        grant,
                        item.clone(),
                        true
                    )
                    .await
                    .expect("current grant required"),
                SourceDetailsRead::Unavailable
            ));
            store
                .sharing_txn(vec![(
                    "UPDATE items SET imdb_id=$1 WHERE id=9007199254740993".into(),
                    vec!["x".repeat(129).into()],
                )])
                .await
                .expect("oversized public identifier");
            assert!(matches!(
                store
                    .source_item_details_snapshot_with_presentation(
                        &"b".repeat(64),
                        grant,
                        item.clone(),
                        true
                    )
                    .await
                    .expect("bounded enrichment"),
                SourceDetailsRead::Capacity
            ));
            assert!(matches!(
                store
                    .source_item_details_snapshot(&"b".repeat(64), grant, item.clone())
                    .await
                    .expect("legacy metadata remains available"),
                SourceDetailsRead::Authorized(_)
            ));
            store
                .sharing_txn(vec![(
                    "UPDATE items SET imdb_id='tt1234567' WHERE id=9007199254740993".into(),
                    vec![],
                )])
                .await
                .expect("restore public identifier");
            let facts = snapshot.files[0].playable_file(&key).expect("closed facts");
            assert_eq!(facts.chapters[0].end_ms, 1500);
            let wire_value = serde_json::to_value(&facts).expect("closed wire");
            let mut injected = wire_value.clone();
            injected["path"] = serde_json::json!("/private/injected");
            assert!(
                serde_json::from_value::<crate::sharing_catalogue_details::SourcePlayableFile>(
                    injected
                )
                .is_err()
            );
            for size in ["-1", "01", "9223372036854775808"] {
                let mut changed = wire_value.clone();
                changed["size"] = serde_json::json!(size);
                assert!(serde_json::from_value::<
                    crate::sharing_catalogue_details::SourcePlayableFile,
                >(changed)
                .expect("string size")
                .validate()
                .is_err());
            }
            let track = serde_json::json!({"index":0,"codec":"aac","channels":2,"sample_rate":48000,"language":"en","title":null,"default":true});
            let mut duplicates = wire_value.clone();
            duplicates["audio_streams"] = serde_json::json!([track.clone(), track.clone()]);
            assert!(
                serde_json::from_value::<crate::sharing_catalogue_details::SourcePlayableFile>(
                    duplicates
                )
                .expect("bounded duplicate tracks")
                .validate()
                .is_err()
            );
            let mut excess_tracks = wire_value.clone();
            excess_tracks["audio_streams"] = serde_json::json!(vec![track; 65]);
            assert!(
                serde_json::from_value::<crate::sharing_catalogue_details::SourcePlayableFile>(
                    excess_tracks
                )
                .is_err()
            );
            let mut excess = wire_value.clone();
            excess["chapters"] = serde_json::json!(vec![
                serde_json::to_value(&facts.chapters[0])
                    .expect("chapter");
                1025
            ]);
            assert!(
                serde_json::from_value::<crate::sharing_catalogue_details::SourcePlayableFile>(
                    excess
                )
                .is_err()
            );
            let detail = serde_json::json!({"item":snapshot.record.item,"files":vec![wire_value.clone();65]});
            assert!(
                serde_json::from_value::<crate::sharing_catalogue_details::SourceItemDetails>(
                    detail
                )
                .is_err()
            );
            let duplicated = serde_json::json!({"item":snapshot.record.item,"files":[wire_value.clone(),wire_value]});
            assert!(
                serde_json::from_value::<crate::sharing_catalogue_details::SourceItemDetails>(
                    duplicated
                )
                .expect("bounded duplicate")
                .validate()
                .is_err()
            );
            let wire = serde_json::to_string(&facts).expect("wire");
            assert!(!wire.contains("PRIVATE") && !wire.contains("/private/"));
            let tuples = vec![(
                snapshot.record.item.library_id.clone(),
                item.clone(),
                file.clone(),
            )];
            assert!(store
                .source_content_files_authorized(
                    grant,
                    identity.server_id,
                    identity.catalogue_epoch,
                    &tuples
                )
                .await
                .expect("current tuples"));
            store
                .sharing_txn(vec![(
                    "UPDATE files SET path='/private/changed.mkv'".into(),
                    vec![],
                )])
                .await
                .expect("benign revision change");
            assert!(store
                .source_content_files_authorized(
                    grant,
                    identity.server_id,
                    identity.catalogue_epoch,
                    &tuples
                )
                .await
                .expect("revision change preserves metadata authority"));
            store.sharing_txn(vec![("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<64) INSERT INTO files(id,item_id,path,size,mtime) SELECT x,9007199254740993,'/synthetic/'||x,20,1000 FROM n".into(),vec![])]).await.expect("65 files fixture");
            assert!(matches!(
                store
                    .source_item_details_snapshot(&"b".repeat(64), grant, item.clone())
                    .await
                    .expect("file count refusal"),
                SourceDetailsRead::Capacity
            ));
            store
                .sharing_txn(vec![("DELETE FROM files WHERE id=64".into(), vec![])])
                .await
                .expect("64 files fixture");
            let SourceDetailsRead::Authorized(snapshot) = store
                .source_item_details_snapshot(&"b".repeat(64), grant, item.clone())
                .await
                .expect("64 admitted")
            else {
                panic!("64 files fit")
            };
            assert_eq!(snapshot.files.len(), 64);
            store
                .sharing_txn(vec![(
                    "UPDATE files SET probe_json=$1 WHERE id<=8".into(),
                    vec![serde_json::to_string(&"x".repeat(1048574))
                        .expect("bounded scalar")
                        .into()],
                )])
                .await
                .expect("aggregate fixture");
            assert!(matches!(
                store
                    .source_item_details_snapshot(&"b".repeat(64), grant, item.clone())
                    .await
                    .expect("aggregate refusal"),
                SourceDetailsRead::Capacity
            ));
            store
                .sharing_txn(vec![
                    (
                        "DELETE FROM files WHERE id<9223372036854775807".into(),
                        vec![],
                    ),
                    (
                        "UPDATE items SET overview=$1".into(),
                        vec!["x".repeat(8193).into()],
                    ),
                ])
                .await
                .expect("oversized public fixture");
            assert!(matches!(
                store
                    .source_item_details_snapshot(&"b".repeat(64), grant, item.clone())
                    .await
                    .expect("public capacity refusal"),
                SourceDetailsRead::Capacity
            ));
            store
                .sharing_txn(vec![("UPDATE items SET overview=NULL".into(), vec![])])
                .await
                .expect("restore public fields");
            let initial = key
                .file_revision(&current(&store, grant).await)
                .expect("initial revision");
            store.sharing_txn(vec![("UPDATE files SET downloaded_subtitles=json_set(downloaded_subtitles,'$[0].vtt','NEW PRIVATE CAPTION BODY')".into(),vec![])]).await.expect("caption body mutation");
            assert_eq!(
                initial,
                key.file_revision(&current(&store, grant).await)
                    .expect("caption bodies have separate resource revisions")
            );
            store.sharing_txn(vec![("UPDATE files SET downloaded_subtitles=json_set(downloaded_subtitles,'$[0].language','fr')".into(),vec![])]).await.expect("caption resource metadata mutation");
            assert_ne!(
                initial,
                key.file_revision(&current(&store, grant).await)
                    .expect("resource metadata revision")
            );
            store
                .sharing_txn(vec![(
                    "UPDATE files SET probe_json=$1".into(),
                    vec!["x".repeat(1048577).into()],
                )])
                .await
                .expect("oversized private snapshot");
            assert!(matches!(
                store
                    .source_item_file_witness(
                        &"b".repeat(64),
                        grant,
                        SourceId::parse("9007199254740993").expect("item"),
                        SourceId::parse("9223372036854775807").expect("file")
                    )
                    .await
                    .expect("typed capacity refusal"),
                SourceDetailsRead::Capacity
            ));
            // Malformed caption JSON must not be evaluated after the raw probe
            // capacity branch has already refused this projection.
            store
                .sharing_txn(vec![(
                    "UPDATE files SET downloaded_subtitles='malformed private JSON'".into(),
                    vec![],
                )])
                .await
                .expect("short circuit witness");
            assert!(matches!(
                store
                    .source_item_file_witness(
                        &"b".repeat(64),
                        grant,
                        SourceId::parse("9007199254740993").expect("item"),
                        SourceId::parse("9223372036854775807").expect("file")
                    )
                    .await
                    .expect("CASE precedes JSON construction"),
                SourceDetailsRead::Capacity
            ));
            store
                .share_scope(grant, 2, vec![], 1010)
                .await
                .expect("scope revocation");
            assert!(matches!(
                store
                    .source_item_file_witness(
                        &"b".repeat(64),
                        grant,
                        SourceId::parse("9007199254740993").expect("item"),
                        SourceId::parse("9223372036854775807").expect("file")
                    )
                    .await
                    .expect("current grant refusal"),
                SourceDetailsRead::Unavailable
            ));
        }
    }
}
