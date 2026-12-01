CREATE VIEW adaptive_source_scope_holders AS
SELECT a.attempt_id, a.sequence, a.worker_node_id, a.phase,
    json_extract(r.binding_json, '$.source_scope.library_id') AS library_id,
    resource.value AS resource_key,
    EXISTS(SELECT 1 FROM json_each(r.binding_json, '$.source_scope.resource_keys') root
           WHERE substr(root.value,1,15)='source_io:root/') AS rooted
FROM media_resource_attempts a JOIN media_resource_requests r
    USING (owner_key,request_id,request_incarnation_id),
    json_each(COALESCE(json_extract(r.binding_json, '$.source_scope.resource_keys'), '["source_io"]')) resource
WHERE a.phase <> 'closed';
-- next statement
CREATE VIEW adaptive_source_scope_changes AS
SELECT changed.library_id, 'source_io:root/' || changed.library_id || '/' ||
    hex(CASE WHEN rtrim(changed.root_path,'/')='' THEN '/' ELSE rtrim(changed.root_path,'/') END) AS resource_key
FROM background_storage_domain_changed_roots changed
UNION
SELECT changed.library_id, 'source_io:' || changed.applied_domain AS resource_key
FROM background_storage_domain_changed_roots changed
WHERE changed.applied_domain IS NOT NULL
UNION
SELECT changed.library_id, 'source_io:' || (
    SELECT json_extract(wanted.value, '$.domain_id')
    FROM background_storage_domain_pending pending, json_each(pending.mappings_json) wanted
    WHERE json_extract(wanted.value, '$.library_id') = changed.library_id
      AND json_extract(wanted.value, '$.root_path') = changed.root_path
)
FROM background_storage_domain_changed_roots changed;
-- next statement
CREATE VIEW adaptive_source_scope_mapping_blockers AS
SELECT DISTINCT held.attempt_id, held.sequence, held.worker_node_id, held.phase, held.library_id, held.resource_key
FROM adaptive_source_scope_holders held JOIN adaptive_source_scope_changes changed
ON held.resource_key = changed.resource_key
   OR held.resource_key = 'source_io'
   OR (held.rooted=0 AND held.library_id=changed.library_id);
-- next statement
CREATE TRIGGER adaptive_source_scope_legacy_apply
BEFORE INSERT ON background_job_commands
WHEN NEW.operation = 'storage_domains_apply'
    AND json_extract(NEW.result_json, '$.verdict') = 'applied'
    AND EXISTS (SELECT 1 FROM adaptive_source_scope_mapping_blockers)
BEGIN
    SELECT RAISE(ABORT, 'adaptive source storage-domain transition blocked');
END;
