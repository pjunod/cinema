-- A provisional source proof binds an asset to a node-local revision key
-- (kept in source_sha256) until the complete content digest promotes it.
-- Existing rows and bindings keep their full-digest proof.
ALTER TABLE subtitle_translation_assets ADD COLUMN source_proof_kind TEXT NOT NULL DEFAULT 'sha256' CHECK(source_proof_kind IN ('sha256','local'));
-- next statement
ALTER TABLE subtitle_translation_assets ADD COLUMN promoted_sha256 TEXT CHECK(promoted_sha256 IS NULL OR (source_proof_kind='local' AND length(promoted_sha256)=64));
-- next statement
ALTER TABLE subtitle_translation_source_bindings ADD COLUMN source_proof_kind TEXT NOT NULL DEFAULT 'sha256' CHECK(source_proof_kind IN ('sha256','local'));
