-- Version 2: retention drives from the curve tables, not their scenes.
--
-- Publication and the prune command both delete the scenes of tables
-- superseded more than seven days ago. Version 1 tested every stored scene
-- against its table with a correlated EXISTS, so each publish and prune read
-- all scenes (some 53,000 on a production copy, 13.7 ms inside a replicated
-- apply every node runs serially). Version 2 walks the expired tables and
-- reaches each one's scenes through the scene key, then deletes those rows
-- by rowid. The rows deleted are the same. Planner statistics are
-- node-local, so the join order and the scene key are fixed in the text: a
-- `(file_id, curve_digest) IN (...)` probe is costed as 25 tables, and a
-- node whose statistics put fewer than 25 tables' worth of scenes in the
-- table would scan every scene again. The rowid delete scans only when the
-- statistics say the scene table holds about a hundred rows or fewer. The
-- marker table is rebuilt to admit version 2.
DROP TRIGGER background_dv_refit_publish;
-- next statement
CREATE TRIGGER background_dv_refit_publish
AFTER INSERT ON background_job_commands WHEN NEW.operation = 'publish_dv_refit'
 AND json_extract(NEW.result_json, '$.outcome') = 'published'
BEGIN
 UPDATE background_dv_refit_titles SET superseded_at_ms = json_extract(NEW.request_json, '$.now_ms')
 WHERE file_id = json_extract(NEW.request_json, '$.title.file_id') AND superseded_at_ms IS NULL
  AND curve_digest IS NOT json_extract(NEW.request_json, '$.title.curve_digest');
 DELETE FROM background_dv_refit_scenes WHERE file_id = json_extract(NEW.request_json, '$.title.file_id')
  AND curve_digest = json_extract(NEW.request_json, '$.title.curve_digest');
 DELETE FROM background_dv_refit_titles WHERE file_id = json_extract(NEW.request_json, '$.title.file_id')
  AND curve_digest = json_extract(NEW.request_json, '$.title.curve_digest');
 INSERT INTO background_dv_refit_titles(file_id, curve_digest, job_id, source_size, source_mtime,
  video_index, probe_revision, helper_identity, fit_version, verdict, reason, gain, scene_count, frames,
  created_at_ms, superseded_at_ms)
 SELECT json_extract(NEW.request_json, '$.title.file_id'), json_extract(NEW.request_json, '$.title.curve_digest'),
  json_extract(NEW.request_json, '$.token.job_id'),
  json_extract(NEW.request_json, '$.title.source_size'), json_extract(NEW.request_json, '$.title.source_mtime'),
  json_extract(NEW.request_json, '$.title.video_index'), json_extract(NEW.request_json, '$.title.probe_revision'),
  json_extract(NEW.request_json, '$.title.helper_identity'), json_extract(NEW.request_json, '$.title.fit_version'),
  json_extract(NEW.request_json, '$.title.verdict'), json_extract(NEW.request_json, '$.title.reason'),
  json_extract(NEW.request_json, '$.title.gain'), json_extract(NEW.request_json, '$.title.scene_count'),
  json_extract(NEW.request_json, '$.title.frames'), json_extract(NEW.request_json, '$.now_ms'), NULL;
 INSERT INTO background_dv_refit_scenes(file_id, curve_digest, scene_index, first_frame, frames, first_pts,
  end_pts, time_base, coefficients, reason, identity_error, fitted_error, gain)
 SELECT json_extract(NEW.request_json, '$.title.file_id'), json_extract(NEW.request_json, '$.title.curve_digest'),
  CAST(scene.key AS INTEGER), json_extract(scene.value, '$.first_frame'), json_extract(scene.value, '$.frames'),
  json_extract(scene.value, '$.first_pts'), json_extract(scene.value, '$.end_pts'),
  json_extract(scene.value, '$.time_base'),
  CASE WHEN json_type(scene.value, '$.coefficients') = 'object' THEN json_extract(scene.value, '$.coefficients') END,
  json_extract(scene.value, '$.reason'), json_extract(scene.value, '$.identity_error'),
  json_extract(scene.value, '$.fitted_error'), json_extract(scene.value, '$.gain')
 FROM json_each(NEW.request_json, '$.scenes') scene;
 DELETE FROM background_dv_refit_scenes WHERE rowid IN (SELECT scene.rowid
  FROM background_dv_refit_titles t CROSS JOIN background_dv_refit_scenes scene
   INDEXED BY sqlite_autoindex_background_dv_refit_scenes_1
  WHERE scene.file_id = t.file_id AND scene.curve_digest = t.curve_digest
   AND t.superseded_at_ms <= json_extract(NEW.request_json, '$.now_ms') - 604800000);
 DELETE FROM background_dv_refit_titles
 WHERE superseded_at_ms <= json_extract(NEW.request_json, '$.now_ms') - 604800000;
 UPDATE background_jobs SET state = 'succeeded', result_ref = json_extract(NEW.result_json, '$.result_ref'),
  owner_node_id = NULL, owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL,
  revision = revision + 1, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
 WHERE id = json_extract(NEW.result_json, '$.job_id');
 UPDATE background_job_waiters SET state = 'succeeded', result_ref = json_extract(NEW.result_json, '$.result_ref'),
  updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
 WHERE job_id = json_extract(NEW.result_json, '$.job_id') AND state = 'pending';
 DELETE FROM background_job_commands WHERE id = NEW.id;
END;
-- next statement
DROP TRIGGER background_dv_refit_prune;
-- next statement
CREATE TRIGGER background_dv_refit_prune
AFTER INSERT ON background_job_commands WHEN NEW.operation = 'prune_dv_refit'
BEGIN
 DELETE FROM background_dv_refit_scenes WHERE rowid IN (SELECT scene.rowid
  FROM background_dv_refit_titles t CROSS JOIN background_dv_refit_scenes scene
   INDEXED BY sqlite_autoindex_background_dv_refit_scenes_1
  WHERE scene.file_id = t.file_id AND scene.curve_digest = t.curve_digest
   AND t.superseded_at_ms <= json_extract(NEW.request_json, '$.now_ms') - 604800000);
 DELETE FROM background_dv_refit_titles
 WHERE superseded_at_ms <= json_extract(NEW.request_json, '$.now_ms') - 604800000;
 DELETE FROM background_dv_refit_outcomes WHERE NOT EXISTS (SELECT 1 FROM files f
  WHERE f.id = background_dv_refit_outcomes.file_id AND f.size = background_dv_refit_outcomes.source_size
   AND f.mtime = background_dv_refit_outcomes.source_mtime);
 DELETE FROM background_job_commands WHERE id = NEW.id;
END;
-- next statement
DROP TABLE background_dv_refit_schema;
-- next statement
CREATE TABLE background_dv_refit_schema (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    version INTEGER NOT NULL CHECK (version IN (1, 2))
) STRICT;
-- next statement
INSERT INTO background_dv_refit_schema VALUES (1, 2);
