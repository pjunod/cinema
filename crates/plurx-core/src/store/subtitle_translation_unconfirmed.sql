-- A boot that resumes an asset already holding a complete content digest
-- binds its node-local attestation at once and re-proves the digest in the
-- background. Until it does, the binding is 'bound'; once it has published a
-- core it is 'published', which keeps the asset out of every durable product.
-- Existing bindings, and every binding an earlier binary writes, stay NULL:
-- they were bound after a complete hash.
ALTER TABLE subtitle_translation_source_bindings ADD COLUMN unconfirmed TEXT CHECK(unconfirmed IS NULL OR unconfirmed IN ('bound','published'));
